---
name: easilith-module
description: Step-by-step architecture guide and checklist for adding or modifying a runtime module in Easilith, including dynamic ModuleRegistry lifecycle, AppConfig/IPC/SQLite wiring, and its dedicated settings page (InlineModuleView inside EasilithSettingsWindow).
---

# Easilith Module Implementation Skill

Use this skill whenever adding a new module (such as HUD Overlay, Telemetry, or a future utility) or modifying an existing module's lifecycle or settings UI in Easilith.

---

## 1. Mandatory Checklist (End-to-End Wiring)

Every Easilith module MUST touch these layers in order:

### A. Dependencies (`Cargo.toml`)
- Add ONLY the minimal `windows = "0.58"` feature flags required by the module.
- Do not add async runtimes (`tokio`), GUI frameworks, or WebView crates.

### B. Configuration (`src/config/mod.rs`)
- Add `enable_<module>_module: bool` (or matching flag) and module-specific settings to `AppConfig`.
- Keep all scalar/enum fields declared **above** map/table/array-of-tables fields (`hotkeys`, `chord_bindings`, `launcher_aliases`) so `toml` serialization never fails.
- Set safe, low-overhead defaults in `AppConfig::default()` and keep the root `config.toml` template in sync.
- Clamp all numeric bounds, validate paths/enums, and reject invalid input inside `AppConfig::sanitize()`.
- Remember: `config.toml` uses `#[serde(default)]` for forward/backward compatibility.

### C. Runtime Controller & Lifecycle (`src/<module>.rs` + `src/modules.rs`)
- Implement a self-contained controller struct with deterministic `Drop`:
  - Signal shutdown (`AtomicBool` + `PostThreadMessageW(WM_QUIT)` or closing `crossbeam-channel` sender).
  - `join()` every spawned `std::thread`.
  - Release every Win32 hook (`UnhookWindowsHookEx`, `UnhookWinEvent`), window (`DestroyWindow`), COM/DXGI/D2D/DWrite object, and SQLite connection.
- Add `Option<YourController>` to `ModuleRegistry` (`src/modules.rs`).
- Update `ModuleRegistry::reconcile(&mut self, cfg: &AppConfig, ...)`:
  - Spawn when enabled, drop (`= None`) when disabled.
  - When any module transitions from enabled to disabled (or finishes an on-demand job), call `ipc::trim_process_working_set()`.
- Update `ModuleRegistry::active_modules_snapshot()` so runtime status is accurately reported to `--settings`.

### D. IPC & Storage (`src/ipc.rs`, `src/storage.rs`)
- Add module status boolean to `ActiveModulesSnapshot` in `src/ipc.rs`.
- If adding fields to `WireEnvelope`, keep **ALL scalar fields above ALL `Option<Struct>` / table fields** (required by `toml` serialization).
- For live preview streams (e.g. HUD / Telemetry), use a Named Shared Memory section (`Local\Easilith<Name>Shm_<SessionId>`) created with the same Protected DACL + High-Integrity SDDL helper from `src/ipc.rs` — never spam Named Pipe messages at high frequency.
- If persisting metadata in SQLite (`src/storage.rs`), add a schema migration with strict row quotas and TTL; never store PII, raw telemetry ticks, or image BLOBs.

### E. Mandatory Dedicated Module Settings Page (`src/settings_ui/`)
**NEVER put module-specific controls inline on the Overview page, and NEVER build fake in-canvas modals over the Overview.**

1. **`src/settings_ui/state.rs`:**
   - Add a variant to `pub(super) enum ModuleId`, append it to `ModuleId::ALL`, and add a `ModuleMeta` entry to `MODULE_REGISTRY` under the appropriate `ModuleCategory` (updating `ModuleCategory::module_count()`).
   - Increment `ACTIVE_MODULE_COUNT` in `src/settings_ui/layout.rs` (arrays sized by `ACTIVE_MODULE_COUNT` include `ModuleId::ALL` and `MODULE_REGISTRY`).
   - Update `SharedSettingsCore`: `module_enabled(module)`, `toggle_module(module)`, `applied_module_enabled(module)`, `reset_module_to_default(module)`, `module_row_dot_color(module)`, `module_row_subtitle(module)`, `module_ram_bytes(module)`, `total_modules_ram_bytes()`, and `module_status_badge(module)`.

2. **`src/settings_ui/layout.rs`:**
   - Increment `ACTIVE_MODULE_COUNT`.
   - Add per-module layout geometry in `ModuleWindowLayout::new(module, dpi)` along with dedicated `RECT` fields for the new module's cards and controls inside the unified right workspace (`ShellLayout` / `CONTENT_LEFT..CONTENT_RIGHT`).

3. **`src/settings_ui/module_window.rs`:**
   - Add hit targets in `ModuleHitTarget` for every interactive control of the new module.
   - Implement `draw_<module>_shapes(...)` and `draw_<module>_text(...)`, wire them into `paint_inline_module(...)`, add hit-testing in `InlineModuleView::hit_test(...)` (and hover tooltips in `InlineModuleView::tooltip_at(...)` if needed), and handle clicks in `InlineModuleView::handle_click(...)` (plus `WM_MOUSEWHEEL` / `WM_KEYDOWN` / modal dialogs in `src/settings_ui/mod.rs` if needed).
   - The common chrome in `paint_inline_module` automatically renders the `"Назад"` button, title/subtitle header, master enable toggle with live RAM/status badge, status line, and the `"По умолчанию"` footer button.
   - Every control change applies immediately via `core.apply_config_immediately(...)`; UI updates repaint via `invalidate_all_windows(&core)`.
   - If the module also needs a heavy standalone viewer/browser/editor/capture window (like `--history`, `--viewer`, `--editor` / `--shot-editor`, `--shot-*`, `--color-picker`, `--kill-pick`), run it as a separate ephemeral child process via `src/lib.rs` (or its dedicated thin launcher under `bins/`).

4. **`src/settings_ui/tabs/{sidebar,category,system}.rs`:**
   - Because category views iterate over `MODULE_REGISTRY` filtered by `ModuleCategory` and sidebar search query, the new module automatically appears in the sidebar counts and category list (`name + live status dot & subtitle + master switch + chevron`).
   - Do NOT add module-specific inline cards to category overview pages or the System tab.

---

## 2. Win32 Safety Rules for Settings Windows

1. **Zero `RefCell` borrows across re-entrant Win32 APIs:**
   - Before calling `CreateWindowExW`, `DestroyWindow`, `ShowWindow`, `SetForegroundWindow`, `SetWindowPos`, `SendMessageW`, `SetCapture`, `ReleaseCapture`, or `IFileOpenDialog::Show`, explicitly drop every `Ref` / `RefMut` borrow on `SharedSettingsCore`.
2. **Single Settings Window & View Switching:**
   - `run_settings_process` enforces a single `EasilithSettingsWindow` instance via `FindWindowW` (restoring and focusing the existing window if already open).
   - Switching between overview and module settings uses `SettingsDialogState::enter_module(module)` / `leave_module()`, followed by resizing to `active_client_size()` via `SetWindowPos` outside any `RefCell` borrow.
3. **DPI & DWM Consistency:**
   - Register/create windows with `WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN`, apply `apply_dark_dwm_frame_colors`, query `GetDpiForWindow`, and handle `WM_DPICHANGED` by recreating `UiFonts`, recalculating `ShellLayout` / `SystemPageLayout` and `InlineModuleView::apply_dpi(new_dpi)`, and calling `SetWindowPos` outside any mutable borrow.
4. **Hotkey / Trigger Capture Routing:**
   - Capture requests use `SharedSettingsCore::begin_capture(target, kind, prompt)` which sets `core.capturing` and sends `IpcRequest::BeginInputCapture(kind)`.
   - When `WM_APP_IPC_EVENT` delivers `InputCapturedHotkey` or `InputCapturedTrigger`, it updates `draft_cfg`, clears `capturing`, and calls `invalidate_all_windows(&core)` so the active module view updates immediately.
5. **Clean Teardown:**
   - On `WM_DESTROY`, cancel any active capture, kill timers, release owned GDI/USER handles (`UiFonts`, `Canvas`, `HICON`), and call `PostQuitMessage(0)` so `--settings` exits with zero leaked handles.

---

## 3. Verification Checklist (Before Finishing)
- [ ] `cargo check`, `cargo test`, and `cargo build --release` pass with zero warnings on `x86_64-pc-windows-msvc`.
- [ ] Clicking a module row on a category page opens its dedicated `InlineModuleView` page; `"Назад"` / `Esc` returns cleanly.
- [ ] Clicking `"По умолчанию"` on a module page resets ONLY that module's fields, not other modules.
- [ ] Toggling the module off destroys all background threads/hooks/handles and returns daemon RAM to 3–6 MB with `0.0%` idle CPU.
- [ ] Moving the settings window across monitors with different DPI scales (e.g. 100% ↔ 150%) re-scales fonts and layout cleanly via `WM_DPICHANGED`.
- [ ] Closing `--settings` exits cleanly with zero orphan processes or leaked GDI handles.
- [ ] Update `docs/CONFIGURATION.md`, `docs/ARCHITECTURE.md`, and `README.md` if new config keys, CLI flags, hotkeys, or modules were added.
