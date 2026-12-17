---
name: win32-rust-systems
description: >-
  Native Windows + Rust systems engineering guidelines using the `windows` crate
  (v0.58+). Use when writing or reviewing Win32 message loops, low-level mouse
  and keyboard hooks (`WH_MOUSE_LL`/`WH_KEYBOARD_LL`), `SetWinEventHook`,
  Per-Monitor DPI v2 window geometry, DWM extended frame bounds, GDI/Direct2D
  rendering, or FFI handle management in Easilith.
---

# Win32 & Rust Systems Engineering Skill

## Core Platform Lock
- Target strictly **native Windows (`x86_64-pc-windows-msvc`) + Rust + Win32 API**.
- Never introduce async runtimes (`tokio`, `async-std`), webviews, Electron, or heavy 3D engines (`wgpu`, `OpenGL`) for core daemon features.
- Keep `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` in `src/main.rs` so release binaries never spawn a console window.

## Event-Driven Zero-CPU Loops
- Every UI/hook/WinEvent thread MUST sleep on blocking OS primitives (`GetMessageW`, `WaitForMultipleObjects`, `crossbeam_channel::Receiver::recv`, `mpsc::Receiver::recv`).
- Never spin in `PeekMessageW` + `thread::sleep` loops while idle.
- When a thread uses `PostThreadMessageW` before a window exists, call `PeekMessageW(..., PM_NOREMOVE)` once on startup to force Windows to allocate the thread message queue before publishing the thread ID.
- Ensure every custom `WM_APP_*` message ID (`0x8000..=0xBFFF`) is unique within its target thread/HWND dispatch map.

## Low-Level Hook Safety (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`)
- Hook callbacks run under Windows' strict `LowLevelHooksTimeout` (default ~300 ms); slow callbacks cause Windows to silently unhook the process.
- Inside hook procedures:
  - **FORBIDDEN:** `SendMessageW`, `WindowFromPoint`, `Mutex::lock`, heap allocations (`String`, `Vec`), file I/O, or blocking channel sends.
  - **REQUIRED:** Lock-free atomic loads (`Ordering::Relaxed`/`Acquire`) + non-blocking `crossbeam_channel::Sender::try_send` into a bounded channel (`capacity <= 64`).
- Register hooks dynamically: only install `WH_MOUSE_LL` or `WH_KEYBOARD_LL` when an enabled module or active capture session actually needs them.

## DPI, DWM Geometry & UIPI
- Call `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` at the very start of `main()` before creating any HWND or querying monitors.
- Account for invisible Windows 10/11 drop-shadow borders via `DwmGetWindowAttribute(..., DWMWA_EXTENDED_FRAME_BOUNDS)` when calculating visual placement.
- Cross-monitor window transfers require a **two-stage `SetWindowPos`**: stage 1 moves onto the destination monitor so Windows updates window DPI; stage 2 recalculates exact scaled size & DWM margins.
- Always guard `WM_NCHITTEST` with `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG, 100)` after fast bounding-box pre-filtering so hung windows never stall the worker thread.
- Check `SetLastError(WIN32_ERROR(0))` + `GetLastError()` after `SetWindowLongPtrW` to detect UIPI blocks cleanly.
- When modifying `WS_EX_LAYERED` alpha, query `GetLayeredWindowAttributes` first and preserve any existing `LWA_COLORKEY` and `COLORREF`.

## FFI, Handle Ownership & `windows` v0.58 Gotchas
- Wrap raw Win32 handles (`HANDLE`, `HICON`, `HFONT`, `HBITMAP`, `HDC`, `HHOOK`, `HWINEVENTHOOK`, `LocalFree` pointers) in RAII structs implementing `Drop`, and clean up partial handles on every error return path (including `thread::Builder::spawn` failure).
- Document every `unsafe` block with a concise `// SAFETY:` comment stating the exact invariant.
- Watch out for Rust float/integer method resolution: `f32::max` shadows `Ord::max`, so always use float literals (`val.round().max(1.0) as i32`, never `.max(1)`).
- Guard raw `HWND` caches against Windows handle reuse (ABA problem) by pairing `HWND` with `GetWindowThreadProcessId` PID verification and `IsWindow(hwnd)`.
- Avoid `String::from_utf16_lossy` allocations in hot WinEvent/hook/filter paths — compare stack UTF-16 slices directly using zero-alloc ASCII comparators (`utf16_eq_ascii`).
