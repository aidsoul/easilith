---
name: windows-security-hardening
description: >-
  Windows desktop application security skill for elevated (`requireAdministrator`)
  native Rust utilities. Use when implementing or auditing Named Pipe/Shared
  Memory SDDL DACLs, file I/O (symlink/TOCTOU/atomic writes), Task Scheduler
  autostart, IPC input validation, or privilege boundaries.
---

# Windows Desktop Security Hardening Skill

## Threat Model Baseline
Easilith runs elevated (`requireAdministrator` manifest in `build.rs`) so it can manage elevated windows across UIPI boundaries. Because it runs at **High Integrity**, every IPC channel, config file, database file, and child process is a privilege-escalation boundary against non-elevated (Medium/Low integrity) local processes.

## IPC & Shared Memory Access Control
- Always construct per-session object names using `ProcessIdToSessionId(GetCurrentProcessId())` (e.g., `\\.\pipe\EasilithControl_<SessionId>`).
- Protect Named Pipes and Shared Memory sections with a **Protected DACL + High Integrity Mandatory Label**:
  - Primary SDDL: `D:P(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NWNR;;;HI)` (Administrators + SYSTEM only, No Write-Up + No Read-Up).
  - Fallback SDDL (non-elevated dev builds): `D:P(A;;GA;;;BA)(A;;GA;;;SY)`.
- Always set `FILE_FLAG_FIRST_PIPE_INSTANCE` (prevents pipe-squatting) and `PIPE_REJECT_REMOTE_CLIENTS` (blocks SMB network access).
- IPC clients MUST open pipes with `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS` to prevent privilege impersonation if a pipe name were contested.
- Never trust payloads arriving over IPC: enforce strict frame size limits (<= 64 KiB), validate protocol version, and run full `AppConfig::sanitize()` before applying or persisting any settings.

## Filesystem Security (Symlinks, TOCTOU & Atomic Writes)
- Resolve `config.toml` and portable DB paths strictly relative to `std::env::current_exe()` parent directory — **never** relative to the mutable current working directory (CWD).
- Reject symbolic links and NTFS junctions (`fs::symlink_metadata()?.file_type().is_symlink()`) on:
  - Target config files and their temporary `.tmp` files;
  - SQLite DB files, all sidecars (`-wal`, `-shm`, `-journal`), quarantine backup paths, and the `%APPDATA%\Easilith` directory itself.
- Enforce file size caps (e.g., 64 KiB for `config.toml`) before reading into memory.
- Perform atomic config writes via unique temporary file creation (`create_new(true)`) + `sync_all()` + rename/replace, preserving malformed user configs on read rather than silently clobbering them.

## Process Spawning & Autostart Safety
- Spawn `schtasks.exe` using the canonical system directory (`GetSystemDirectoryW` + `\schtasks.exe`) — never rely on `PATH` resolution.
- Spawn child processes (`--settings`) directly via `Command::new(std::env::current_exe()?)` with explicit `.args([...])` and null stdio — never invoke `cmd.exe /C` or PowerShell strings.
- Obtain the current Windows account identity for Task Scheduler XML via kernel-backed `GetUserNameW` (`advapi32`), **never** from spoofable `USERNAME`/`USERDOMAIN` environment variables, and strictly XML-escape all interpolated fields (`&`, `<`, `>`, `"`, `'`).

## SQLite & Data Minimization
- Always use parameterized queries (`rusqlite::params![]`); never format untrusted strings into SQL.
- Enforce `PRAGMA trusted_schema = OFF;` so a tampered database file cannot execute arbitrary SQL via triggers or views.
- Validate bounds on every string length and integer coordinate read back from SQLite.
- Never persist PII (window titles, raw `C:\Users\...` paths, clipboard contents, keystrokes) or secrets to disk.
