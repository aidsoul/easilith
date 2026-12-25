---
name: easilith-release-version
description: Checklist for SemVer version bumps, Windows PE version/manifest resource metadata sync, documentation alignment, and release build verification in Easilith.
---

# Easilith Release & Versioning Skill

Use this skill whenever preparing a new version bump or GitHub release of Easilith.

---

## 1. SemVer Rules
- **PATCH (`X.Y.Z` → `X.Y.(Z+1)`):** Bug fixes, compiler warning fixes, Win32 resource metadata fixes, security hardening, and documentation updates without new user-facing features.
- **MINOR (`X.Y.Z` → `X.(Y+1).0`):** New modules, new hotkeys/actions, new config options, or noticeable UX additions that remain backwards-compatible with existing `config.toml` and SQLite schemas.
- **MAJOR (`X.Y.Z` → `(X+1).0.0`):** Breaking configuration/IPC/storage changes.

Never reuse a previously published GitHub Release tag (`vX.Y.Z`). `env!("CARGO_PKG_VERSION")` drives both UI display and `src/updater.rs` version comparison.

---

## 2. Files That MUST Stay Synchronized
Update all of these places in the same commit:

1. **Root `Cargo.toml` and `bins/{app,editor,viewer}/Cargo.toml`:**
   - `version = "X.Y.Z"` (must match identically across all 4 crates)
2. **`bins/common_build.rs`:**
   - Manifest: `<assemblyIdentity version="X.Y.Z.0" processorArchitecture="*" name="{identity_name}" type="win32"/>`
   - Keep `<description>` in `RT_MANIFEST` **pure ASCII** (avoid `rc.exe` / SxS `os error 14001` corruption); localized Russian descriptions belong in `VERSIONINFO` `FileDescription` only.
   - Verify Windows PE `VS_VERSION_INFO` strings remain intact:
     - `res.set_language(0x0419);` (Russian — Russia)
     - `ProductName` = `"Easilith"`
     - `FileDescription` = localized per launcher (`"Easilith"`, `"Редактор изображений Easilith"`, `"Просмотр изображений Easilith"`)
     - `CompanyName` = `"AidSoul"`
     - `LegalCopyright` = `"Copyright (C) 2026 AidSoul"` (keep ASCII to avoid `rc.exe` codepage corruption)
     - `InternalName` / `OriginalFilename` = per launcher in `bins/{app,editor,viewer}/build.rs`
3. **`README.md`:**
   - Top version badge: `version-X.Y.Z`

---

## 3. Documentation & Template Sync
Before tagging a release, verify that any changes since the last tag are reflected in:
- `config.toml` (root default template matches `AppConfig::default()`).
- `docs/CONFIGURATION.md` (new keys, numeric bounds, enums, hotkeys, chords, aliases).
- `docs/ARCHITECTURE.md` (new modules, CLI flags, SQLite schema version, IPC requests).
- `README.md` and `TODO.md` (completed items removed from TODO, new modules/hotkeys documented).
- `AGENTS.md` and `.agents/skills/*` if project layout or conventions changed.

---

## 4. Release Verification Checklist
- [ ] `cargo test --workspace --all-targets` passes with zero failures.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes cleanly.
- [ ] `cargo build --workspace --release --target x86_64-pc-windows-msvc` completes with **zero compiler warnings**.
- [ ] Windows File Properties (`easilith.exe`, `easilith-editor.exe`, `easilith-viewer.exe` → **Подробно**) show:
  - File/Product version `X.Y.Z.0` / `X.Y.Z`
  - Copyright (`Авторские права`): `Copyright (C) 2026 AidSoul`
  - Language (`Язык`): `Русский (Россия)`
- [ ] Daemon starts cleanly, stays at 3–6 MB RAM and `0.0%` idle CPU, and `--settings` opens and closes cleanly.
- [ ] Publish GitHub Release `vX.Y.Z` with `Easilith-Portable-X.Y.Z.zip` (`easilith.exe`, `easilith-editor.exe`, `easilith-viewer.exe`, `easilith_core.dll`), `Easilith-Setup-X.Y.Z.exe` (built from `installer/easilith.iss`), and their `.sha256` files for `src/updater.rs` verification.
