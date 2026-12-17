---
name: easilith-architecture-memory
description: >-
  Easilith's ultra-low-RAM (3-6 MB idle) and 0.0% CPU architecture skill. Use
  when modifying daemon vs ephemeral Settings UI separation, Named Pipe IPC,
  dynamic module loading/unloading (`ModuleRegistry`), working-set trimming, or
  implementing future Direct2D HUD, ETW telemetry, and On-Demand DXGI/WGC
  screenshot modules.
---

# Easilith Ultra-Low-RAM Architecture Skill

## Single Binary, Two Process Modes
- **Mode 1 — Background Daemon (`Easilith.exe`, mutex `Local\EasilithSingleInstanceMutex`)**:
  - Pure Win32 API only: system tray, compact dark popup menu, Named Pipe IPC server, and currently enabled modules.
  - Target footprint: **3–6 MB RAM** and **0.0% CPU** while idle.
- **Mode 2 — Ephemeral Settings UI (`Easilith.exe --settings [--tab general|hotkeys|modules]`, mutex `Local\EasilithSettingsInstanceMutex`)**:
  - Spawned on demand from the tray via `Command::new(std::env::current_exe()?)` (never via `cmd.exe`).
  - Destroys all GDI resources and exits completely (`PostQuitMessage(0)`) on window close so Windows reclaims 100% of its memory and prevents long-term heap fragmentation in the daemon.
  - Supports graceful standalone fallback if launched without the daemon running.

## Dynamic Module Unloading (`ModuleRegistry`)
- Every feature subsystem MUST be toggleable at runtime and stored as an `Option<Controller>` (or optional `HHOOK`) inside `ModuleRegistry`.
- When a module is disabled:
  1. Immediately drop its controller (`Option::take()`), stopping OS threads (`join`), unhooking `WH_MOUSE_LL` / `WH_KEYBOARD_LL` / `SetWinEventHook`, destroying helper HWNDs (e.g., lazy `FocusProxyWindow`), and closing SQLite connections.
  2. Call `ipc::trim_process_working_set()` (`SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0)`) so Windows reclaims freed pages immediately.
- Disabled modules MUST consume **0% CPU, 0 threads, 0 hooks, and 0 extra RAM**.

## Named Pipe IPC Rules (`src/ipc.rs`)
- Transport: single-instance per-session Named Pipe (`\\.\pipe\EasilithControl_<SessionId>`) using **Overlapped I/O** on a single thread sleeping on `WaitForMultipleObjects`.
- **NEVER call `FlushFileBuffers` on an overlapped Named Pipe**: it blocks synchronously until the peer reads every byte and can deadlock shutdown or hung clients.
- **TOML Wire Envelope Rule (`toml = "0.8"`)**: All scalar fields (`u16`, `String`, `bool`, `usize`, `u8`, `u32`, enum strings) MUST be declared **before** all table/struct fields (`modules`, `config`) in `WireEnvelope` — otherwise `toml::to_string` fails at runtime with `Error::ValueAfterTable`.
- Enforce strict 64 KiB max frame size; disconnect immediately on malformed/oversized frames and emit `IpcRequest::ClientDisconnected` so the daemon cancels any active input capture and unhooks temporary hooks.
- Post `WM_APP_IPC_EVENT` to the Settings HWND on unexpected client disconnect so `save_in_flight` or input capture states never stall.

## Blueprints for Future Modules (Strict Zero-Idle Rules)
1. **Direct2D HUD Overlay**: Use native **Direct2D + DirectWrite + DirectComposition** (no `wgpu`/OpenGL). Redraw strictly on data change (1–2 Hz), reusing pre-allocated string formatting buffers (`buf.clear(); write!(...)`). Destroy all D2D/DComp interfaces when hidden or disabled.
2. **FPS & Hardware Telemetry**:
   - **Dual-Sleep**: (1) Threads & ETW session completely stopped when HUD/preview is off; (2) paused via `EVENT_SYSTEM_FOREGROUND` when no 3D/game app is focused.
   - **Split Cadence**: Fast ETW FPS/frametime (250–500 ms) vs slow hardware sensors (1000–2000 ms).
   - **Lock-Free Double Buffer / Seqlock**: Fixed-size `#[repr(C)]` primitive struct (`f32`/`u32`/`u64`, zero `String`/`Vec`), mirrored to a Protected-DACL Shared Memory block (`Local\EasilithTelemetryShm_<SessionId>`) for live Settings preview.
3. **On-Demand Screenshots**: Initialize DXGI Desktop Duplication or Windows Graphics Capture **only** on hotkey trigger, grab a single frame, and immediately `Drop` all DXGI/WGC COM objects so DWM and G-Sync/FreeSync are never impacted in the background.

## Release Build Profile
- Preserve `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, and `strip = true` in `Cargo.toml` for fast `--settings` cold start (~30–50 ms) and minimal binary size.
