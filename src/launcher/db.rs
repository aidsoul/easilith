use super::index::{
    compute_live_frecency, fold_lower, normalize_path_key, record_frecency_hit,
    strip_folded_prefix_tail, DbItemRow, ItemKind, QueryAliasRow, RamIndex, MAX_INDEX_ENTRIES,
};
use crate::config::{reject_symlink_path, resolve_config_path};
use crate::storage::now_unix_secs;
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const LAUNCHER_DB_NAME: &str = "launcher.db";
const APPDATA_SUBDIR: &str = "Easilith";
const LAUNCHER_SCHEMA_VERSION: i64 = 1;
const DB_CHANNEL_CAPACITY: usize = 512;
const WRITE_DEBOUNCE_MS: u64 = 1500;
const BATCH_FLUSH_THRESHOLD: usize = 256;

#[derive(Debug, Clone)]
pub enum LauncherDbCmd {
    UpsertItem(DbItemRow),
    UpdateMtime {
        path_key: String,
        mtime_unix: u64,
    },
    RemoveSubtree {
        path_key: String,
    },
    RenamePath {
        old_path_key: String,
        new_path_orig: String,
        new_name_orig: String,
    },
    RecordLaunch {
        path_key: String,
        query_norm: Option<String>,
        now_secs: u64,
    },
    ResetFrecency {
        path_key: String,
    },
    /// Commits a full crawl/reconcile pass: upserts all discovered items with `seen_gen`,
    /// removes entries with older `seen_gen`, optionally imports UserAssist once, and re-hydrates RAM.
    CommitFullScan {
        items: Vec<DbItemRow>,
        prune_missing: bool,
    },
    /// Commits a scoped rescan of one root (e.g. after `ReadDirectoryChangesW` buffer overflow).
    CommitRootRescan {
        root_prefix_key: String,
        items: Vec<DbItemRow>,
    },
    Shutdown,
}

/// Dedicated single-threaded SQLite WAL worker (`easilith-launcher-db`) with 1.5s write debounce,
/// zero CPU when idle, and automatic corruption quarantine.
pub struct LauncherDbWorker {
    tx: Sender<LauncherDbCmd>,
    handle: Option<JoinHandle<()>>,
}

impl LauncherDbWorker {
    pub fn start(ram_index: Arc<RwLock<RamIndex>>) -> Option<Self> {
        let (tx, rx) = bounded::<LauncherDbCmd>(DB_CHANNEL_CAPACITY);
        let handle = thread::Builder::new()
            .name("easilith-launcher-db".into())
            .spawn(move || {
                run_launcher_db_worker(rx, ram_index);
            })
            .ok()?;
        Some(Self {
            tx,
            handle: Some(handle),
        })
    }

    pub fn try_send(&self, cmd: LauncherDbCmd) {
        let _ = self.tx.try_send(cmd);
    }

    pub fn send_blocking(&self, cmd: LauncherDbCmd) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for LauncherDbWorker {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.tx.send(LauncherDbCmd::Shutdown);
            let _ = handle.join();
        }
    }
}

// ============================================================================
// Portable / AppData DB Open, Symlink Guards & Corruption Auto-Recovery
// ============================================================================

fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn reject_db_and_sidecar_symlinks(db_path: &Path) -> std::io::Result<()> {
    reject_symlink_path(db_path, "Refusing to open launcher DB through symlink")?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sidecar_path(db_path, suffix);
        reject_symlink_path(&sidecar, "Refusing to open launcher DB sidecar through symlink")?;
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

fn quarantine_corrupt_db(db_path: &Path) {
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
                || reject_symlink_path(&backup, "Refusing to quarantine onto symlink").is_err()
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

fn resolve_roaming_appdata_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::FOLDERID_RoamingAppData;
        if let Some(p) = crate::config::query_known_folder_path(&FOLDERID_RoamingAppData) {
            return Some(p);
        }
    }
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn open_portable_or_appdata_launcher_db() -> rusqlite::Result<Connection> {
    let portable_path = resolve_config_path(LAUNCHER_DB_NAME);
    let appdata_path = resolve_roaming_appdata_dir().map(|r| r.join(APPDATA_SUBDIR).join(LAUNCHER_DB_NAME));

    let prefer_appdata = match appdata_path.as_ref() {
        Some(ap) => {
            let p_mtime = fs::symlink_metadata(&portable_path)
                .and_then(|m| m.modified())
                .ok();
            let a_mtime = fs::symlink_metadata(ap).and_then(|m| m.modified()).ok();
            match (p_mtime, a_mtime) {
                (Some(pt), Some(at)) => at > pt,
                (None, Some(_)) => true,
                _ => false,
            }
        }
        None => false,
    };

    if !prefer_appdata {
        for attempt in 0..3 {
            match open_with_recovery(&portable_path) {
                Ok(conn) => return Ok(conn),
                Err(_) if attempt < 2 => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    }

    let Some(ap) = appdata_path else {
        return open_with_recovery(&portable_path);
    };
    if let Some(app_dir) = ap.parent() {
        if reject_symlink_path(app_dir, "Refusing to create AppData directory through symlink")
            .is_err()
        {
            return Err(rusqlite::Error::InvalidPath(app_dir.to_path_buf()));
        }
        if fs::create_dir_all(app_dir).is_err() {
            return Err(rusqlite::Error::InvalidPath(app_dir.to_path_buf()));
        }
    }
    open_with_recovery(&ap).or_else(|_| open_with_recovery(&portable_path))
}

fn open_in_memory_fallback_db() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "PRAGMA trusted_schema = OFF;
         PRAGMA foreign_keys = ON;",
    )?;
    init_schema(&conn)?;
    Ok(conn)
}

fn open_with_recovery(db_path: &Path) -> rusqlite::Result<Connection> {
    match try_open_and_init(db_path) {
        Ok(conn) => Ok(conn),
        Err(err) if is_corruption_error(&err) => {
            quarantine_corrupt_db(db_path);
            try_open_and_init(db_path)
        }
        Err(err) => Err(err),
    }
}

fn try_open_and_init(db_path: &Path) -> rusqlite::Result<Connection> {
    if reject_db_and_sidecar_symlinks(db_path).is_err() {
        return Err(rusqlite::Error::InvalidPath(db_path.to_path_buf()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags)?;

    conn.execute_batch(
        "PRAGMA trusted_schema = OFF;
         PRAGMA foreign_keys = ON;
         PRAGMA cell_size_check = ON;
         PRAGMA cache_size = -1024;
         PRAGMA mmap_size = 0;
         PRAGMA temp_store = FILE;
         PRAGMA busy_timeout = 2000;
         PRAGMA auto_vacuum = INCREMENTAL;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA journal_size_limit = 2097152;",
    )?;

    // Propagate real SQLite errors (SQLITE_BUSY, SQLITE_LOCKED, SQLITE_READONLY, etc.)
    // so transient locks or read-only directories are never misclassified as corruption.
    let quick_res: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if !quick_res.eq_ignore_ascii_case("ok") {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(format!("Launcher SQLite quick_check failed: {}", quick_res)),
        ));
    }

    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    let user_ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);
    if user_ver >= LAUNCHER_SCHEMA_VERSION {
        return Ok(());
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS db_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS items (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             path_key TEXT NOT NULL UNIQUE,
             path_orig TEXT NOT NULL,
             name_orig TEXT NOT NULL,
             name_fold TEXT NOT NULL,
             kind INTEGER NOT NULL CHECK(kind IN (0, 1, 2, 3)),
             source_root INTEGER NOT NULL DEFAULT 0,
             target_path TEXT,
             mtime_unix INTEGER NOT NULL DEFAULT 0,
             launch_count INTEGER NOT NULL DEFAULT 0,
             frecency_score REAL NOT NULL DEFAULT 0.0,
             last_launched INTEGER NOT NULL DEFAULT 0,
             seen_gen INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_items_kind_frecency
             ON items(kind, frecency_score DESC);
         CREATE INDEX IF NOT EXISTS idx_items_last_launched
             ON items(last_launched DESC) WHERE last_launched > 0;
         CREATE TABLE IF NOT EXISTS query_aliases (
             query_norm TEXT NOT NULL CHECK(length(query_norm) BETWEEN 1 AND 32),
             item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
             select_count INTEGER NOT NULL DEFAULT 1,
             last_used INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (query_norm, item_id)
         );
         CREATE INDEX IF NOT EXISTS idx_query_aliases_query
             ON query_aliases(query_norm, select_count DESC);",
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES (?1, ?2)",
        params!["schema_version", LAUNCHER_SCHEMA_VERSION.to_string()],
    )?;
    let _ = conn.execute_batch("PRAGMA user_version = 1;");
    Ok(())
}

// ============================================================================
// Hydration & Queries
// ============================================================================

fn load_all_items(conn: &Connection) -> Vec<DbItemRow> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, path_key, path_orig, name_orig, name_fold, kind, source_root,
                target_path, mtime_unix, launch_count, frecency_score, last_launched
         FROM items
         LIMIT ?1",
    ) else {
        return out;
    };
    let Ok(rows) = stmt.query_map(params![MAX_INDEX_ENTRIES as i64], |r| {
        Ok(DbItemRow {
            id: r.get(0)?,
            path_key: r.get(1)?,
            path_orig: r.get(2)?,
            name_orig: r.get(3)?,
            name_fold: r.get(4)?,
            kind: ItemKind::from_i64(r.get::<_, i64>(5)?),
            source_root: r.get::<_, i64>(6)?.max(0) as u32,
            target_path: r.get(7)?,
            mtime_unix: r.get::<_, i64>(8)?.max(0) as u64,
            launch_count: r.get::<_, i64>(9)?.max(0) as u32,
            frecency_score: r.get::<_, f64>(10)?.max(0.0),
            last_launched: r.get::<_, i64>(11)?.max(0) as u64,
        })
    }) else {
        return out;
    };
    for item in rows.flatten() {
        out.push(item);
    }
    out
}

fn load_all_aliases(conn: &Connection) -> Vec<QueryAliasRow> {
    let mut out = Vec::new();
    let Ok(mut stmt) =
        conn.prepare("SELECT query_norm, item_id, select_count FROM query_aliases")
    else {
        return out;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok(QueryAliasRow {
            query_norm: r.get(0)?,
            item_id: r.get(1)?,
            select_count: r.get::<_, i64>(2)?.max(0) as u32,
        })
    }) else {
        return out;
    };
    for al in rows.flatten() {
        out.push(al);
    }
    out
}

fn get_meta_i64(conn: &Connection, key: &str) -> i64 {
    conn.query_row(
        "SELECT value FROM db_meta WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|s| s.parse::<i64>().ok())
    .unwrap_or(0)
}

fn set_meta(conn: &Connection, key: &str, value: &str) {
    let _ = conn.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES (?1, ?2)",
        params![key, value],
    );
}

fn path_prefix_upper_bound(prefix_with_backslash: &str) -> String {
    // '\' is ASCII 0x5C; next character is ']' (0x5D).
    let mut upper = prefix_with_backslash.to_string();
    if upper.ends_with('\\') {
        upper.pop();
        upper.push(']');
    } else {
        upper.push(']');
    }
    upper
}

// ============================================================================
// One-Shot HKCU UserAssist Bootstrap (Zero UAC)
// ============================================================================

#[cfg(windows)]
fn rot13_string(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            'a'..='m' | 'A'..='M' => ((c as u8) + 13) as char,
            'n'..='z' | 'N'..='Z' => ((c as u8) - 13) as char,
            _ => c,
        })
        .collect()
}

/// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\UserAssist` once on first run
/// (no UAC required) and returns `(lowercase_filename_or_path -> (run_count, last_exec_unix))`.
#[cfg(windows)]
fn read_user_assist_stats() -> HashMap<String, (u32, u64)> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_BINARY,
        REG_VALUE_TYPE,
    };

    const SUBKEYS: [&str; 2] = [
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\UserAssist\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\Count",
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\UserAssist\{F4E57C4B-2036-45F0-A9AB-443BCFE33D9F}\Count",
    ];
    // Windows FILETIME (100ns since 1601-01-01) -> Unix epoch (1970-01-01) delta in 100ns ticks.
    const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;

    let mut stats: HashMap<String, (u32, u64)> = HashMap::new();

    for subkey in SUBKEYS {
        let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey = HKEY::default();
        // SAFETY: Read-only HKCU registry query for the current user's UserAssist stats.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wide.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
        };
        if rc != ERROR_SUCCESS || hkey.is_invalid() {
            continue;
        }

        let mut index = 0u32;
        let mut name_buf = [0u16; 512];
        let mut data_buf = [0u8; 256];

        loop {
            let mut name_len = name_buf.len() as u32;
            let mut data_len = data_buf.len() as u32;
            let mut val_type = REG_VALUE_TYPE(0);
            let enum_rc = unsafe {
                RegEnumValueW(
                    hkey,
                    index,
                    windows::core::PWSTR(name_buf.as_mut_ptr()),
                    &mut name_len,
                    None,
                    Some(&mut val_type.0),
                    Some(data_buf.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if enum_rc != ERROR_SUCCESS {
                break;
            }
            index += 1;

            // Win7/10/11 UserAssist v5 binary record is 72 bytes:
            // offset 4..8: run_count (u32 LE), offset 60..68: last_exec FILETIME (u64 LE).
            if val_type != REG_BINARY || data_len < 68 {
                continue;
            }
            let run_count = u32::from_le_bytes([
                data_buf[4],
                data_buf[5],
                data_buf[6],
                data_buf[7],
            ]);
            if run_count == 0 {
                continue;
            }
            let filetime = u64::from_le_bytes([
                data_buf[60],
                data_buf[61],
                data_buf[62],
                data_buf[63],
                data_buf[64],
                data_buf[65],
                data_buf[66],
                data_buf[67],
            ]);
            let last_unix = if filetime > FILETIME_UNIX_EPOCH_TICKS {
                (filetime - FILETIME_UNIX_EPOCH_TICKS) / 10_000_000
            } else {
                now_unix_secs().saturating_sub(7 * 86_400)
            };

            let encoded_name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
            let decoded = rot13_string(&encoded_name);
            let leaf = decoded
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&decoded)
                .trim()
                .to_lowercase();
            if leaf.is_empty() || leaf.starts_with("ueme_") {
                continue;
            }

            stats
                .entry(leaf)
                .and_modify(|(cnt, ts)| {
                    *cnt = cnt.saturating_add(run_count);
                    *ts = (*ts).max(last_unix);
                })
                .or_insert((run_count, last_unix));
        }

        unsafe {
            let _ = RegCloseKey(hkey);
        }
    }

    stats
}

#[cfg(not(windows))]
fn read_user_assist_stats() -> HashMap<String, (u32, u64)> {
    HashMap::new()
}

fn apply_user_assist_once(conn: &mut Connection) {
    if get_meta_i64(conn, "userassist_imported") != 0 {
        return;
    }
    let stats = read_user_assist_stats();
    if stats.is_empty() {
        set_meta(conn, "userassist_imported", "1");
        return;
    }

    let now = now_unix_secs();
    let Ok(tx) = conn.transaction() else {
        return;
    };

    let candidates: Vec<(i64, String, Option<String>)> = {
        let Ok(mut stmt) = tx.prepare(
            "SELECT id, path_orig, target_path FROM items WHERE kind IN (2, 3) AND launch_count = 0",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        }) else {
            return;
        };
        rows.flatten().collect()
    };

    if let Ok(mut upd) = tx.prepare(
        "UPDATE items SET launch_count = ?1, frecency_score = ?2, last_launched = ?3 WHERE id = ?4",
    ) {
        for (id, path_orig, target_path) in candidates {
            let mut matched: Option<(u32, u64)> = None;
            for cand_path in [target_path.as_deref(), Some(path_orig.as_str())]
                .into_iter()
                .flatten()
            {
                let leaf = cand_path
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(cand_path)
                    .to_lowercase();
                if let Some(&st) = stats.get(&leaf) {
                    matched = Some(st);
                    break;
                }
            }
            if let Some((run_count, last_unix)) = matched {
                let seed_raw = (run_count.min(100) as f64).ln_1p() * 8.0;
                let seed_score = compute_live_frecency(seed_raw, last_unix, now).max(1.0);
                let _ = upd.execute(params![
                    run_count.min(10_000) as i64,
                    seed_score,
                    last_unix as i64,
                    id
                ]);
            }
        }
    }

    let _ = tx.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES ('userassist_imported', '1')",
        [],
    );
    let _ = tx.commit();
}

// ============================================================================
// Debounced Batch Coalescer & Worker Loop
// ============================================================================

enum PendingEvent {
    Upsert(DbItemRow),
    UpdateMtime {
        path_key: String,
        mtime_unix: u64,
    },
    RemoveSubtree {
        path_key: String,
    },
    Rename {
        old_path_key: String,
        new_path_orig: String,
        new_name_orig: String,
    },
    Launch {
        path_key: String,
        query_norm: Option<String>,
        now_secs: u64,
    },
    ResetFrecency {
        path_key: String,
    },
}

struct PendingLauncherBatch {
    events: Vec<PendingEvent>,
    /// Index of the most recent coalescable `Upsert`/`UpdateMtime` for each `path_key`
    /// since the last structural barrier (`RemoveSubtree` or `Rename`).
    last_path_idx: HashMap<String, usize>,
    first_dirty_at: Option<Instant>,
}

impl PendingLauncherBatch {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            last_path_idx: HashMap::new(),
            first_dirty_at: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    fn total_len(&self) -> usize {
        self.events.len()
    }

    fn mark_dirty(&mut self) {
        if self.first_dirty_at.is_none() {
            self.first_dirty_at = Some(Instant::now());
        }
    }

    fn time_until_flush(&self) -> Option<Duration> {
        let started = self.first_dirty_at?;
        Some(Duration::from_millis(WRITE_DEBOUNCE_MS).saturating_sub(started.elapsed()))
    }

    fn push_upsert(&mut self, item: DbItemRow) {
        if let Some(&idx) = self.last_path_idx.get(&item.path_key) {
            if let Some(slot) = self.events.get_mut(idx) {
                *slot = PendingEvent::Upsert(item);
                self.mark_dirty();
                return;
            }
        }
        let key = item.path_key.clone();
        let idx = self.events.len();
        self.events.push(PendingEvent::Upsert(item));
        self.last_path_idx.insert(key, idx);
        self.mark_dirty();
    }

    fn push_mtime(&mut self, path_key: String, mtime_unix: u64) {
        if let Some(&idx) = self.last_path_idx.get(&path_key) {
            match self.events.get_mut(idx) {
                Some(PendingEvent::Upsert(item)) => {
                    item.mtime_unix = mtime_unix;
                    self.mark_dirty();
                    return;
                }
                Some(PendingEvent::UpdateMtime {
                    mtime_unix: prev, ..
                }) => {
                    *prev = mtime_unix;
                    self.mark_dirty();
                    return;
                }
                _ => {}
            }
        }
        let idx = self.events.len();
        self.last_path_idx.insert(path_key.clone(), idx);
        self.events.push(PendingEvent::UpdateMtime {
            path_key,
            mtime_unix,
        });
        self.mark_dirty();
    }

    fn push_remove(&mut self, path_key: String) {
        if matches!(
            self.events.last(),
            Some(PendingEvent::RemoveSubtree { path_key: prev }) if prev == &path_key
        ) {
            self.mark_dirty();
            return;
        }
        // Barrier: subsequent upserts/mtimes under this path must execute after subtree deletion.
        self.last_path_idx.clear();
        self.events.push(PendingEvent::RemoveSubtree { path_key });
        self.mark_dirty();
    }

    fn push_rename(&mut self, old_path_key: String, new_path_orig: String, new_name_orig: String) {
        // Barrier: preserve exact causal order between prior upserts/deletes and this rename.
        self.last_path_idx.clear();
        self.events.push(PendingEvent::Rename {
            old_path_key,
            new_path_orig,
            new_name_orig,
        });
        self.mark_dirty();
    }

    fn push_launch(&mut self, path_key: String, query_norm: Option<String>, now_secs: u64) {
        self.events.push(PendingEvent::Launch {
            path_key,
            query_norm,
            now_secs,
        });
        self.mark_dirty();
    }

    fn push_reset_frecency(&mut self, path_key: String) {
        self.events.push(PendingEvent::ResetFrecency { path_key });
        self.mark_dirty();
    }

    fn flush(&mut self, conn: &mut Connection) {
        if self.is_empty() {
            self.first_dirty_at = None;
            return;
        }
        let events = std::mem::take(&mut self.events);
        self.last_path_idx.clear();
        self.first_dirty_at = None;

        let cur_gen = get_meta_i64(conn, "seen_gen").max(1);
        let Ok(tx) = conn.transaction() else {
            return;
        };

        // Replay coalesced events strictly in causal FIFO order inside a single transaction.
        for event in events {
            match event {
                PendingEvent::Upsert(item) => {
                    if let Ok(mut stmt) = tx.prepare_cached(
                        "INSERT INTO items (
                            path_key, path_orig, name_orig, name_fold, kind,
                            source_root, target_path, mtime_unix, seen_gen
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                         ON CONFLICT(path_key) DO UPDATE SET
                            path_orig = excluded.path_orig,
                            name_orig = excluded.name_orig,
                            name_fold = excluded.name_fold,
                            kind = excluded.kind,
                            source_root = excluded.source_root,
                            target_path = COALESCE(excluded.target_path, items.target_path),
                            mtime_unix = excluded.mtime_unix,
                            seen_gen = excluded.seen_gen",
                    ) {
                        let _ = stmt.execute(params![
                            item.path_key,
                            item.path_orig,
                            item.name_orig,
                            item.name_fold,
                            item.kind.as_i64(),
                            item.source_root as i64,
                            item.target_path,
                            item.mtime_unix as i64,
                            cur_gen,
                        ]);
                    }
                }
                PendingEvent::UpdateMtime {
                    path_key,
                    mtime_unix,
                } => {
                    if let Ok(mut stmt) =
                        tx.prepare_cached("UPDATE items SET mtime_unix = ?1 WHERE path_key = ?2")
                    {
                        let _ = stmt.execute(params![mtime_unix as i64, path_key]);
                    }
                }
                PendingEvent::RemoveSubtree { path_key } => {
                    let prefix = if path_key.ends_with('\\') {
                        path_key.clone()
                    } else {
                        format!("{}\\", path_key)
                    };
                    let upper = path_prefix_upper_bound(&prefix);
                    if let Ok(mut stmt) = tx.prepare_cached(
                        "DELETE FROM items WHERE path_key = ?1 OR (path_key >= ?2 AND path_key < ?3)",
                    ) {
                        let _ = stmt.execute(params![path_key, prefix, upper]);
                    }
                }
                PendingEvent::Rename {
                    old_path_key,
                    new_path_orig,
                    new_name_orig,
                } => {
                    apply_rename_in_tx(&tx, &old_path_key, &new_path_orig, &new_name_orig);
                }
                PendingEvent::Launch {
                    path_key,
                    query_norm,
                    now_secs,
                } => {
                    let existing = tx
                        .prepare_cached(
                            "SELECT id, frecency_score, last_launched FROM items WHERE path_key = ?1",
                        )
                        .ok()
                        .and_then(|mut stmt| {
                            stmt.query_row(params![path_key], |r| {
                                Ok((
                                    r.get::<_, i64>(0)?,
                                    r.get::<_, f64>(1)?,
                                    r.get::<_, i64>(2)?.max(0) as u64,
                                ))
                            })
                            .optional()
                            .ok()
                            .flatten()
                        });
                    if let Some((id, old_score, last_launched)) = existing {
                        let new_score = record_frecency_hit(old_score, last_launched, now_secs);
                        if let Ok(mut stmt) = tx.prepare_cached(
                            "UPDATE items
                             SET launch_count = launch_count + 1,
                                 frecency_score = ?1,
                                 last_launched = ?2
                             WHERE id = ?3",
                        ) {
                            let _ = stmt.execute(params![new_score, now_secs as i64, id]);
                        }
                        if let Some(q) = query_norm {
                            let trimmed = q.trim();
                            if !trimmed.is_empty() && trimmed.chars().count() <= 32 {
                                if let Ok(mut stmt) = tx.prepare_cached(
                                    "INSERT INTO query_aliases (query_norm, item_id, select_count, last_used)
                                     VALUES (?1, ?2, 1, ?3)
                                     ON CONFLICT(query_norm, item_id) DO UPDATE SET
                                        select_count = select_count + 1,
                                        last_used = excluded.last_used",
                                ) {
                                    let _ = stmt.execute(params![trimmed, id, now_secs as i64]);
                                }
                            }
                        }
                    }
                }
                PendingEvent::ResetFrecency { path_key } => {
                    if let Ok(mut stmt) = tx.prepare_cached(
                        "DELETE FROM query_aliases
                         WHERE item_id IN (SELECT id FROM items WHERE path_key = ?1)",
                    ) {
                        let _ = stmt.execute(params![path_key]);
                    }
                    if let Ok(mut stmt) = tx.prepare_cached(
                        "UPDATE items
                         SET launch_count = 0, frecency_score = 0.0, last_launched = 0
                         WHERE path_key = ?1",
                    ) {
                        let _ = stmt.execute(params![path_key]);
                    }
                }
            }
        }

        let _ = tx.commit();
    }
}

fn apply_rename_in_tx(
    tx: &rusqlite::Transaction<'_>,
    old_path_key: &str,
    new_path_orig: &str,
    new_name_orig: &str,
) {
    let new_path_key = normalize_path_key(new_path_orig);
    let new_name_fold = fold_lower(new_name_orig);

    // If destination key (or any descendant subtree under it) already exists, remove colliding rows first.
    if old_path_key != new_path_key {
        let _ = tx.execute("DELETE FROM items WHERE path_key = ?1", params![new_path_key]);
        let new_prefix = if new_path_key.ends_with('\\') {
            new_path_key.clone()
        } else {
            format!("{}\\", new_path_key)
        };
        let new_upper = path_prefix_upper_bound(&new_prefix);
        let _ = tx.execute(
            "DELETE FROM items WHERE path_key >= ?1 AND path_key < ?2",
            params![new_prefix, new_upper],
        );
    }

    let _ = tx.execute(
        "UPDATE items
         SET path_key = ?1, path_orig = ?2, name_orig = ?3, name_fold = ?4
         WHERE path_key = ?5",
        params![
            new_path_key,
            new_path_orig,
            new_name_orig,
            new_name_fold,
            old_path_key
        ],
    );

    // Cascade prefix update for any children if the renamed item was a directory.
    let old_prefix = if old_path_key.ends_with('\\') {
        old_path_key.to_string()
    } else {
        format!("{}\\", old_path_key)
    };
    let upper = path_prefix_upper_bound(&old_prefix);
    let new_orig_trimmed = if new_path_orig.len() > 3 && new_path_orig.ends_with('\\') {
        &new_path_orig[..new_path_orig.len() - 1]
    } else {
        new_path_orig
    };

    let children: Vec<(i64, String, String)> = {
        let Ok(mut stmt) = tx.prepare(
            "SELECT id, path_key, path_orig FROM items WHERE path_key >= ?1 AND path_key < ?2",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map(params![old_prefix, upper], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        }) else {
            return;
        };
        rows.flatten().collect()
    };

    if let Ok(mut upd) =
        tx.prepare("UPDATE items SET path_key = ?1, path_orig = ?2 WHERE id = ?3")
    {
        let old_len = old_path_key.len();
        for (id, child_key, child_orig) in children {
            if child_key.len() > old_len && child_key.is_char_boundary(old_len) {
                let tail_key = &child_key[old_len..];
                let tail_orig = strip_folded_prefix_tail(&child_orig, old_path_key)
                    .unwrap_or(tail_key);
                let updated_key = format!("{}{}", new_path_key, tail_key);
                let updated_orig = format!("{}{}", new_orig_trimmed, tail_orig);
                let _ = upd.execute(params![updated_key, updated_orig, id]);
            }
        }
    }
}

fn commit_full_scan(
    conn: &mut Connection,
    items: Vec<DbItemRow>,
    prune_missing: bool,
) -> usize {
    let next_gen = get_meta_i64(conn, "seen_gen").saturating_add(1).max(1);
    let Ok(tx) = conn.transaction() else {
        return 0;
    };

    if let Ok(mut stmt) = tx.prepare(
        "INSERT INTO items (
            path_key, path_orig, name_orig, name_fold, kind,
            source_root, target_path, mtime_unix, seen_gen
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(path_key) DO UPDATE SET
            path_orig = excluded.path_orig,
            name_orig = excluded.name_orig,
            name_fold = excluded.name_fold,
            kind = excluded.kind,
            source_root = excluded.source_root,
            target_path = COALESCE(excluded.target_path, items.target_path),
            mtime_unix = excluded.mtime_unix,
            seen_gen = excluded.seen_gen",
    ) {
        for item in items.into_iter().take(MAX_INDEX_ENTRIES) {
            let _ = stmt.execute(params![
                item.path_key,
                item.path_orig,
                item.name_orig,
                item.name_fold,
                item.kind.as_i64(),
                item.source_root as i64,
                item.target_path,
                item.mtime_unix as i64,
                next_gen,
            ]);
        }
    }

    if prune_missing {
        let _ = tx.execute("DELETE FROM items WHERE seen_gen < ?1", params![next_gen]);
    }

    let _ = tx.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES ('seen_gen', ?1)",
        params![next_gen.to_string()],
    );
    let _ = tx.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES ('last_reconcile_unix', ?1)",
        params![now_unix_secs().to_string()],
    );
    let _ = tx.commit();

    // One-time UserAssist bootstrap immediately after the first real index scan populates apps.
    apply_user_assist_once(conn);

    let _ = conn.execute_batch(
        "PRAGMA incremental_vacuum(64);
         PRAGMA wal_checkpoint(PASSIVE);
         PRAGMA optimize;",
    );

    conn.query_row("SELECT COUNT(*) FROM items", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize
}

fn commit_root_rescan(conn: &mut Connection, root_prefix_key: &str, items: Vec<DbItemRow>) {
    let next_gen = get_meta_i64(conn, "seen_gen").saturating_add(1).max(1);
    let Ok(tx) = conn.transaction() else {
        return;
    };

    if let Ok(mut stmt) = tx.prepare(
        "INSERT INTO items (
            path_key, path_orig, name_orig, name_fold, kind,
            source_root, target_path, mtime_unix, seen_gen
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(path_key) DO UPDATE SET
            path_orig = excluded.path_orig,
            name_orig = excluded.name_orig,
            name_fold = excluded.name_fold,
            kind = excluded.kind,
            source_root = excluded.source_root,
            target_path = COALESCE(excluded.target_path, items.target_path),
            mtime_unix = excluded.mtime_unix,
            seen_gen = excluded.seen_gen",
    ) {
        for item in items {
            let _ = stmt.execute(params![
                item.path_key,
                item.path_orig,
                item.name_orig,
                item.name_fold,
                item.kind.as_i64(),
                item.source_root as i64,
                item.target_path,
                item.mtime_unix as i64,
                next_gen,
            ]);
        }
    }

    let prefix = if root_prefix_key.ends_with('\\') {
        root_prefix_key.to_string()
    } else {
        format!("{}\\", root_prefix_key)
    };
    let upper = path_prefix_upper_bound(&prefix);
    let _ = tx.execute(
        "DELETE FROM items WHERE path_key >= ?1 AND path_key < ?2 AND seen_gen < ?3",
        params![prefix, upper, next_gen],
    );
    let _ = tx.execute(
        "INSERT OR REPLACE INTO db_meta (key, value) VALUES ('seen_gen', ?1)",
        params![next_gen.to_string()],
    );
    let _ = tx.commit();
}

fn hydrate_ram_from_db(conn: &Connection, ram_index: &Arc<RwLock<RamIndex>>) {
    let rows = load_all_items(conn);
    let aliases = load_all_aliases(conn);
    if let Ok(mut guard) = ram_index.write() {
        guard.hydrate(rows, aliases);
    }
}

fn run_launcher_db_worker(rx: Receiver<LauncherDbCmd>, ram_index: Arc<RwLock<RamIndex>>) {
    let mut conn = match open_portable_or_appdata_launcher_db() {
        Ok(c) => c,
        Err(err) => {
            crate::diag_log::log_warn(
                "launcher",
                format!(
                    "Failed to open on-disk launcher.db ({}); falling back to in-memory SQLite",
                    err
                ),
            );
            match open_in_memory_fallback_db() {
                Ok(mem) => mem,
                Err(_) => {
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            LauncherDbCmd::CommitFullScan { items, .. } => {
                                if let Ok(mut guard) = ram_index.write() {
                                    guard.hydrate(items, Vec::new());
                                }
                            }
                            LauncherDbCmd::Shutdown => break,
                            _ => {}
                        }
                    }
                    return;
                }
            }
        }
    };

    // Immediate startup hydration so `Win+F` is usable within milliseconds of daemon launch.
    hydrate_ram_from_db(&conn, &ram_index);

    let mut pending = PendingLauncherBatch::new();

    loop {
        let next_cmd = match pending.time_until_flush() {
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            },
            Some(wait_dur) => {
                if wait_dur.is_zero() {
                    pending.flush(&mut conn);
                    continue;
                }
                match rx.recv_timeout(wait_dur) {
                    Ok(cmd) => Some(cmd),
                    Err(RecvTimeoutError::Timeout) => {
                        pending.flush(&mut conn);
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
            LauncherDbCmd::UpsertItem(item) => {
                pending.push_upsert(item);
                if pending.total_len() >= BATCH_FLUSH_THRESHOLD {
                    pending.flush(&mut conn);
                }
            }
            LauncherDbCmd::UpdateMtime {
                path_key,
                mtime_unix,
            } => {
                pending.push_mtime(path_key, mtime_unix);
            }
            LauncherDbCmd::RemoveSubtree { path_key } => {
                pending.push_remove(path_key);
                if pending.total_len() >= BATCH_FLUSH_THRESHOLD {
                    pending.flush(&mut conn);
                }
            }
            LauncherDbCmd::RenamePath {
                old_path_key,
                new_path_orig,
                new_name_orig,
            } => {
                pending.push_rename(old_path_key, new_path_orig, new_name_orig);
            }
            LauncherDbCmd::RecordLaunch {
                path_key,
                query_norm,
                now_secs,
            } => {
                pending.push_launch(path_key, query_norm, now_secs);
            }
            LauncherDbCmd::ResetFrecency { path_key } => {
                pending.push_reset_frecency(path_key);
            }
            LauncherDbCmd::CommitFullScan {
                items,
                prune_missing,
            } => {
                pending.flush(&mut conn);
                let _ = commit_full_scan(&mut conn, items, prune_missing);
                hydrate_ram_from_db(&conn, &ram_index);
                let _ = conn.execute_batch("PRAGMA shrink_memory;");
            }
            LauncherDbCmd::CommitRootRescan {
                root_prefix_key,
                items,
            } => {
                pending.flush(&mut conn);
                commit_root_rescan(&mut conn, &root_prefix_key, items);
                hydrate_ram_from_db(&conn, &ram_index);
                let _ = conn.execute_batch("PRAGMA shrink_memory;");
            }
            LauncherDbCmd::Shutdown => {
                pending.flush(&mut conn);
                break;
            }
        }
    }

    pending.flush(&mut conn);
    let _ = conn.execute_batch(
        "PRAGMA incremental_vacuum(32);
         PRAGMA optimize;
         PRAGMA wal_checkpoint(TRUNCATE);",
    );
}
