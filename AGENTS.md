# Easilith — AI Engineering Rules (`AGENTS.md`)

Easilith is a native Windows 10/11 desktop utility written in pure Rust against the Win32 API (`windows = "0.58"`, target `x86_64-pc-windows-msvc`). Follow every rule below strictly.

---

## 1. Platform & Stack Lock
- **100% Native Rust + Win32:** Never introduce Electron, Tauri, WebView2, HTML/CSS/JS, Qt, egui, wgpu, or async runtimes (`tokio`, `async-std`).
- **Minimal Dependencies:** Only add Win32 feature flags to `windows = "0.58"` in `Cargo.toml` when actually required. Avoid heavy external crates.
- **Shared Core DLL + 3 Thin Launchers, Ephemeral UI Processes:**
  - `easilith_core.dll` — shared native Win32 runtime library built from root crate (`src/lib.rs`, exported entry points `easilith_run_app`, `easilith_run_editor`, `easilith_run_viewer`).
  - `easilith.exe` — thin launcher for the resident background daemon (target 3–6 MB working set, `0.0%` idle CPU; `--autostart`), ephemeral `--settings` UI, and capture/utility child processes (`--history`, `--shot-region`, `--shot-screen`, `--shot-window`, `--shot-pin`, `--shot-ocr`, `--shot-scroll`, `--color-picker`, `--kill-pick`, `--toast`).
  - `easilith-editor.exe` — thin launcher with its own PE icon (ID `1`) and `FileDescription` for the Image/Annotation Editor (standalone or file path).
  - `easilith-viewer.exe` — thin launcher with its own PE icon (ID `1`) and `FileDescription` for the Image Viewer (standalone or file path; also used by `HKCU` image associations).
  - Legacy `--editor` / `--shot-editor` / `--viewer` / `--shot-viewer` flags passed to `easilith.exe` forward to the matching sibling launcher when present.

---

## 2. Core Architectural Invariants
1. **Dynamic Load / Unload (`src/modules.rs`):**
   - Every runtime module MUST be stored as `Option<Controller>` inside `ModuleRegistry`.
   - When disabled in `AppConfig`, `ModuleRegistry::reconcile` MUST drop the controller (`None`), cleanly joining threads and releasing all hooks, COM/DXGI/D2D interfaces, SQLite connections, and `HWND`s, followed by `ipc::trim_process_working_set()`.
   - On-demand modules (e.g. `src/screenshots/`) MUST NOT keep background DXGI/WGC sessions alive; capture one frame on hotkey and drop immediately.
2. **0.0% Idle CPU:**
   - Use blocking OS waits (`GetMessageW`, `WaitForMultipleObjects`, `crossbeam-channel::Receiver::recv`) on native `std::thread`s.
   - Never spin-poll or run idle 60/144 Hz timers.
3. **Zero-Allocation Hot Paths:**
   - Low-level hooks (`WH_MOUSE_LL`, `WH_KEYBOARD_LL`) MUST be strictly non-blocking: no heap allocations, no mutex locks, no `SendMessageW`, no file/DB I/O. Push compact `Copy` events via `try_send` to a bounded `crossbeam-channel` (capacity `64`).
   - Re-use scratch buffers (`String::clear()` + `write!`) in telemetry/HUD/UI loops where appropriate.

---

## 3. Mandatory UI Architecture: Unified Settings Window + Dedicated Module Page
**CRITICAL RULE — NEVER VIOLATE:**
- **Every module's settings MUST live on its own dedicated module page** (`InlineModuleView` in `src/settings_ui/module_window.rs`, laid out by `ModuleWindowLayout` in `src/settings_ui/layout.rs`).
- **NEVER place module-specific configuration controls inline on the Overview page or inside fake in-canvas modal overlays.**
- **Overview / Category & System Tabs (`src/settings_ui/tabs/{sidebar,category,system}.rs` inside `EasilithSettingsWindow`) responsibilities ONLY:**
  - Unified instant-apply navigation & overview: sidebar categories, system-wide settings (`run_at_startup`, process RAM telemetry), and module cards (`ModuleId::ALL`) with master enable/disable switches, live runtime status summaries, and `"Настроить"` buttons to enter a module page.
- **Inline Module Page (`InlineModuleView` inside `EasilithSettingsWindow`) responsibilities:**
  - Hosted inside the single `EasilithSettingsWindow` (`src/settings_ui/mod.rs`), sharing `Rc<RefCell<SharedSettingsCore>>` and the single `IpcClient` (no extra Named Pipes or duplicate windows).
  - Entered via `SettingsDialogState::enter_module(module)` and exited via `leave_module()` (back button / `Esc`), resizing the window to `active_client_size()` with Win11 dark DWM frame and Per-Monitor DPI v2 scaling (`WM_DPICHANGED` + `AdjustWindowRectExForDpi`).
  - Contains the back button, master enable toggle with live status/RAM badge, all module-specific settings/pickers/sub-lists/hotkeys (instant-apply on change via `core.apply_config_immediately(...)`), and `"По умолчанию"` (resets ONLY that module via `reset_module_to_default(module)`).
  - Any state change (config edit, IPC `RuntimeState` / `ApplyResult` / `InputCaptured*` / `WindowHistoryCleared`) repaints open windows via `invalidate_all_windows(&core)`.
- **Heavy Tool Windows:** Dedicated media/browsing tools (Screenshot History `--history` / `run_history_process`, Image Viewer `--viewer`, Image/Annotation Editor `--editor` / `--shot-editor`, Capture/OCR/Pin/Scroll overlays, Color Picker `--color-picker`, Process Killer picker `--kill-pick`) MUST remain separate ephemeral child processes, never embedded inside the daemon or settings overview.

When adding or modifying a module, follow the dedicated skill at `.agents/skills/easilith-module/SKILL.md`.

---

## 4. Win32, Rust & Security Rules
- **Re-entrancy & `RefCell` Safety:** NEVER hold a `RefCell` borrow (`borrow()` / `borrow_mut()`) on `SharedSettingsCore` across any Win32 call that can synchronously dispatch nested window messages or open modal loops:
  - `CreateWindowExW`, `DestroyWindow`, `ShowWindow`, `SetForegroundWindow`, `SetWindowPos`, `SendMessageW`, `SetCapture`, `ReleaseCapture`, `IFileOpenDialog::Show`.
  - Always extract needed data into local variables, drop the borrow, call Win32, and re-borrow if needed.
- **RAII Resource Cleanup:** Wrap GDI/USER resources (`UiFonts`, `Canvas`, `HICON`) so `DeleteObject` / `DestroyIcon` / `DeleteDC` run deterministically on `Drop` and on `WM_DPICHANGED` font recreation.
- **Per-Monitor DPI v2:** Always query `GetDpiForWindow(hwnd)` and compute logical-to-physical pixels via `scale(px, dpi)`. Never hardcode 96-DPI pixel coordinates without scaling.
- **Consistent Win32 FFI Declarations:** When declaring raw `extern "system"` Win32 functions across multiple modules (e.g. `OpenProcessToken`), keep identical parameter/return types across the crate to avoid `clashing_extern_declarations` warnings.
- **TOML Serialization (`src/ipc.rs`, `src/config/mod.rs`):** In `WireEnvelope` and `AppConfig`, ALL scalar fields MUST be declared **before** any `Option<Struct>` / map / table / array-of-tables fields (`toml` crate rejects scalars serialized after tables).
- **Security & Storage:**
  - Clamp and validate every config field in `AppConfig::sanitize()` (`src/config/mod.rs`).
  - Protect Named Pipes, Mutexes, and Shared Memory with Protected DACL + High-Integrity SDDL (`src/ipc.rs`).
  - Validate user-chosen file/folder paths against symlinks/reparse points and TOCTOU races (`src/screenshots/io.rs`, `src/config/fs_io.rs`).
  - Keep SQLite (`src/storage.rs`) strictly bounded with row quotas/TTL, zero PII, zero image BLOBs, and zero raw telemetry ticks.

---

## 5. Release & Versioning
- **Always Sync Versions Before Release:** `env!("CARGO_PKG_VERSION")` drives UI display and GitHub auto-update comparisons (`src/updater.rs`). Whenever preparing a release or shipping new functionality, verify the latest published GitHub release version and bump root `Cargo.toml`, `bins/{app,editor,viewer}/Cargo.toml` (`version = "X.Y.Z"`), `bins/common_build.rs` (`<assemblyIdentity version="X.Y.Z.0" .../>`), and the version badge in `README.md` together.
- Follow `.agents/skills/easilith-release-version/SKILL.md` for SemVer bumps and release checklist verification.

