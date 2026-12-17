---
name: sqlite-embedded-governance
description: >-
  Embedded SQLite (`rusqlite`) design, privacy, RAM budget, and SSD-longevity
  rules for Easilith. Use whenever designing tables, writing migrations,
  choosing between `config.toml` and SQLite, tuning PRAGMAs, or adding
  persistence for existing or future modules.
---

# Embedded SQLite Governance Skill

## Storage Boundary: `config.toml` vs SQLite vs Forbidden

### Store in `config.toml` (Atomic Swap)
- Bootstrap daemon configuration, module master switches (`enable_*`), global hotkeys, titlebar triggers, Free Cursor interval, Alt+Tab mode, autostart flag, and global exclusion lists.
- Must remain human-readable, small (<= 64 KiB), and readable in < 1 ms without initializing SQLite.

### Store in SQLite (`src/storage.rs`)
- Structured, indexed, growing datasets with strict row caps and TTLs:
  - `windows`: Window placements keyed by `(lower(exe_name)::class_name, monitor_topology)` (cap: 1,000 rows, TTL: 180 days).
  - Planned v3+ tables (implement only when corresponding module is built):
    - `app_profiles` (per-exe rules, cap: 500)
    - `hud_layouts` (compact bitmask presets, cap: 32)
    - `perf_sessions` (1 aggregated summary row written **once** when a 3D session ends, cap: 500, TTL: 90 days)
    - `screenshot_index` (relative filename + dimensions metadata only, cap: 2,000)

### STRICTLY FORBIDDEN in SQLite (Never Persist)
1. **High-frequency raw telemetry ticks** (FPS/frametime/sensors at 250–1000 ms) — destroys SSD TBW, inflates WAL, breaks 0% idle. Keep strictly in RAM / Shared Memory ring buffers.
2. **Binary BLOBs** (PNG screenshots, window thumbnails, HICON bitmaps, font atlases) — inflates DB file and page cache. Save images as normal files on disk; store only relative filenames in SQLite.
3. **Volatile Win32 state** (`HWND`, `PID`, `HMONITOR`, hidden windows list, active Borderless restore rects) — meaningless after restart and vulnerable to handle-reuse (ABA) bugs.
4. **PII & Secrets** — NEVER store window titles (`GetWindowTextW` leaks browser tabs, chats, banking pages, document names), clipboard data, keystroke logs, credentials, or raw user filesystem paths (`C:\Users\<Name>\...`).
5. **Unbounded diagnostic logs** — never log events to SQLite.

## Mandatory SQLite PRAGMA Profile (3–6 MB RAM Budget)
Always apply these PRAGMAs immediately upon opening `Connection`:
```sql
PRAGMA trusted_schema = OFF;
PRAGMA foreign_keys = ON;
PRAGMA cell_size_check = ON;
PRAGMA cache_size = -256;          -- 256 KiB cap (down from 2 MiB default)
PRAGMA mmap_size = 0;              -- zero mmap Working Set inflation
PRAGMA temp_store = FILE;          -- keep sort/migration scratch out of RAM
PRAGMA busy_timeout = 2000;
PRAGMA auto_vacuum = INCREMENTAL;  -- must precede table creation on fresh DBs
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA journal_size_limit = 524288; -- 512 KiB WAL cap
```

## Lazy Lifecycle, Debouncing & Migrations
- **Lazy Open**: Do not open SQLite or spawn the DB worker thread if all DB-backed modules are disabled.
- **IPC-Mediated Access**: While the daemon is running, `--settings` must query/clear DB state via Named Pipe IPC rather than opening SQLite concurrently. Direct offline access is only for standalone mode or when the module is unloaded.
- **Debounced Batch Commits**: Coalesce rapid updates (e.g., window drags) in memory for ~1.2 s and commit in a single transaction. When clean, block on `rx.recv()` for 0.0% CPU idle.
- **Incremental Maintenance**: Prefer `PRAGMA incremental_vacuum(64)` + `PRAGMA optimize` over full `VACUUM` during routine maintenance; run `PRAGMA wal_checkpoint(TRUNCATE)` on clean shutdown.
- **Forward-Only Migrations**: Track schema version via `PRAGMA user_version` + `db_meta`, migrate inside a single transaction, and enforce `CHECK(...)` constraints on columns.
- **Corruption Auto-Recovery**: Verify `PRAGMA quick_check(1)` on open; on `DatabaseCorrupt` / `NotADatabase`, verify no symlinks, move the corrupt file to `.corrupt.<unix>`, remove sidecars (`-wal`, `-shm`, `-journal`), and reinitialize cleanly.
