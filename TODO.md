# Easilith — TODO и план развития

Все изменения и новые модули обязаны соблюдать архитектурные инварианты Easilith:
- **Динамическая загрузка/выгрузка:** каждый фоновый модуль хранится как `Option<Controller>` в `ModuleRegistry` (`src/modules.rs`). При отключении его потоки, хуки, COM/DX-ресурсы, SQLite и окна полностью уничтожаются (`Drop`), затем вызывается `ipc::trim_process_working_set()`.
- **0.0% CPU в простое:** только нативные `std::thread` и блокирующие системные ожидания (`GetMessageW`, `WaitForMultipleObjects`, `crossbeam-channel`), без `tokio` и без поллинга.
- **On-Demand & Zero-Allocation на горячих путях:** тяжёлые инструменты работают в эфемерных дочерних процессах; хуки не аллоцируют память и не блокируются; буферы форматирования переиспользуются (`String::clear()` + `write!`).
- **Ресурсы и SSD:** минимальные зависимости (`windows = "0.58"`), атомарная запись без симлинков, дебаунс в SQLite, без PII и BLOB-данных в БД.

---

## 1. Надёжность и исправления (Приоритет P0)

- [x] **Конфигурация (`src/config.rs`):**
  - [x] Добавить `#[serde(default = ...)]` ко всем оставшимся полям `AppConfig` (`enable_middle_click_transfer`, `enable_wheel_opacity`, `free_cursor_interval_ms`, `excluded_classes`, `hotkeys`), чтобы удаление или опечатка в одном поле не сбрасывали весь `config.toml`.
  - [x] Показывать предупреждающий тост при ошибке парсинга `config.toml` вместо молчаливого отката к `AppConfig::default()`.
  - [x] Реализовать fallback в `%APPDATA%\Easilith\config.toml`, если каталог рядом с `easilith.exe` доступен только для чтения (например, `C:\Program Files\Easilith`), единообразно с `windows.db` и `launcher.db`.
- [x] **Системные broadcast-события главного демона (`src/main.rs`, `src/tray.rs`):**
  - [x] Вынести приём broadcast-сообщений из `HWND_MESSAGE` в скрытое top-level окно демона (или выделенный обработчик), чтобы демон гарантированно получал `WM_QUERYENDSESSION`, `WM_ENDSESSION`, `TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_POWERBROADCAST` независимо от состояния модуля `secondary_taskbar`.
  - [x] На `TaskbarCreated` (рестарт `explorer.exe`) восстанавливать иконку в трее и переустанавливать `WH_MOUSE_LL` / `WH_KEYBOARD_LL`.
  - [x] На `WM_ENDSESSION` корректно восстанавливать скрытые/свёрнутые/borderless-окна и выполнять финальный `WAL` checkpoint.
  - [x] На `WM_POWERBROADCAST` (выход из сна) и `WM_DISPLAYCHANGE` проверять целостность хуков и сбрасывать кеши топологии.
- [x] **Неблокирующий автозапуск (`src/main.rs`):**
  - [x] Заменить синхронный `config::sync_autostart` в обработчике IPC `IpcRequest::ApplyConfig` на неблокирующий вариант, чтобы `schtasks.exe` в elevated-режиме не фризил главный цикл демона (`tray`, IPC, `WM_HOTKEY`).
- [x] **Синхронизация документации и шаблонов (`README.md`, `AGENTS.md`, `config.toml`):**
  - [x] Добавить модуль `WindowSnap` (`src/window_snap.rs`) в `README.md` и корневой `config.toml`.
  - [x] Привести дефолтные хоткеи в корневом `config.toml` в соответствие с `AppConfig::default()` (`PrintScreen = "CaptureRegion"`, `Shift+PrintScreen = "CaptureScreen"`).
  - [x] Обновить ссылки в `AGENTS.md` (`tabs/{sidebar,category,system}.rs` вместо `tabs/general.rs`) и лимит IPC-фрейма в `README.md` (`256 КБ` вместо `64 КБ`).

---

## 2. Инженерное качество и рефакторинг (Приоритет P1)

- [x] **Юнит-тесты (`#[cfg(test)]`) для Win32-независимой логики:**
  - [x] `src/config.rs`: `AppConfig::sanitize()`, проверка отсутствующих полей (`#[serde(default)]`), TOML round-trip (защита от `ValueAfterTable`).
  - [x] `src/hotkeys.rs`: парсинг, канонизация и конфликты хоткеев и триггеров заголовка.
  - [x] `src/ipc.rs`: `FrameDecoder` (фрагментация, лимит 256 КБ, невалидные заголовки) и `WireEnvelope` TOML round-trip.
  - [x] `src/storage.rs`: миграция SQLite v1 → v2, валидация `WindowStorageRecord`, квоты LRU.
  - [x] `src/launcher/index.rs`: `fuzzy_score`, `swap_ru_en_layout`, дедупликация и ранжирование `RamIndex`.
  - [x] `src/screenshots/`: `CapturedFrame::crop`, повороты `rotate_90` / `rotate_180` в `io.rs`.
- [x] **Декомпозиция монолитных файлов:**
  - [x] Разбить `src/settings_ui/module_window.rs` (~8.8k строк) на отдельные файлы страниц модулей (`src/settings_ui/pages/<module>.rs`).
  - [x] Разбить `src/screenshots/editor.rs` (~6.8k строк) на подмодули (состояние/undo, рендер холста, инструменты, тулбар/IO).
  - [x] Поэтапно разделить `src/image_viewer.rs` (~3.7k строк) и `src/ui_common.rs` (~3.4k строк).
- [x] **Опциональное диагностическое логирование (off by default):**
  - [x] Добавить кольцевой буфер последних ошибок в памяти (0 байт записи на диск в обычном режиме) и/или флаг запуска `--log` для диагностики сбоев хуков, IPC, SQLite и DXGI/WGC у пользователей.

---

## 3. Улучшения существующих модулей (Приоритет P1–P2)

### 3.1. Быстрый поиск (`src/launcher/`, `Win+F`)
- [x] **Встроенный калькулятор и конвертер:** вычисление выражений (`= 1920*9/16`, `0xFF`, проценты, цвета `#1e1e1e`) на лету без индекса, БД и фоновой RAM; `Enter` копирует результат в буфер.
- [x] **Системные команды и URL:** префикс `>` для быстрых действий (`lock`, `sleep`, `settings`, `shot`, `restart explorer`, `empty bin`) и прямое открытие URL.
- [x] **Префиксы фильтрации:** `app:`, `file:`, `dir:` для быстрого сужения выдачи.
- [x] **Поиск по открытым окнам:** переключение на активное окно по заголовку/процессу прямо из `Win+F`.

### 3.2. Скриншоты и редактор (`src/screenshots/`)
- [x] **Pin to Screen (закрепление фрагмента поверх окон):** кнопка в превью / хоткей открывает эфемерное `WS_EX_TOPMOST`-окно с захваченным изображением (зум колесом, прозрачность, перетаскивание, закрытие по `Esc`/двойному клику с освобождением 100% RAM).
- [x] **Нативный OCR (текст с экрана):** распознавание текста через встроенный WinRT `Windows.Media.Ocr.OcrEngine` on-demand в процессе `--shot-*` (0 внешних крейтов, 0 фоновой RAM), копирование результата в буфер.
- [x] **Лупа + пипетка (Color Picker) в `overlay.rs`:** пиксельная лупа при выделении области и копирование цвета под курсором (`HEX` / `RGB`).
- [x] **Отложенный захват (таймер 3–5 с):** для захвата контекстных меню и тултипов, закрывающихся при нажатии хоткея.
- [x] **Улучшения редактора (`editor.rs`):** поворот на 90°/180° и отражение H/V (переиспользовать `rotate_90`/`rotate_180` из `io.rs`), изменение размера холста (Resize).

### 3.3. Управление окнами (`src/window_ops.rs`, `src/window_memory.rs`, `src/storage.rs`)
- [ ] **Профили приложений (`app_profiles`, схема SQLite v3+):** правила на конкретный `.exe` (лимит 500 строк, без PII) — авто-включение Free Cursor при фокусе игры, авто-borderless, исключения для прозрачности/прилипания.
- [ ] **Хоткеи раскладки окон по сетке:** быстрое размещение активного окна в левую/правую половину, четверти или трети (удобно для ultrawide-мониторов).

---

## 4. Планируемые крупные модули (Приоритет P2–P3)

### 4.1. Оверлей HUD (Direct2D + DirectWrite + DirectComposition)
**Статус:** TODO  
**Предполагаемый модуль:** `src/hud_overlay.rs`

- [ ] Создать прозрачное click-through окно (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) со стеком **Direct2D + DirectWrite + DirectComposition** через крейт `windows` (без `wgpu`/`OpenGL`).
- [ ] Рендеринг строго **по событию изменения данных** (1–2 Гц для метрик, без холостой перерисовки на 60/144 Гц).
- [ ] Переиспользуемые буферы форматирования строк (`"38 °C"`, `"3620 MHz"`, `"144 FPS"`) без создания `String` на каждый тик.
- [ ] Переключатель в `AppConfig`: `enable_hud_overlay: bool`, позиция/масштаб/прозрачность/набор отображаемых метрик.
- [ ] При `enable_hud_overlay = false` (или при авто-скрытии) — полностью освобождать `IDCompositionDevice` / `ID2D1DeviceContext` / `IDWriteTextFormat` и уничтожать HWND.
- [ ] **Точки интеграции:**
  - `src/modules.rs`: поле `hud_overlay: Option<HudOverlayController>` в `ModuleRegistry::reconcile`.
  - `src/config.rs`: поля `enable_hud_overlay`, `hud_auto_hide_on_desktop`, параметры макета HUD и валидация в `AppConfig::sanitize()`.
  - `src/settings_ui/`: новый вариант в `ModuleId` (`state.rs`) и отдельная страница модуля с живым превью HUD через Shared Memory.

### 4.2. FPS и телеметрия железа (ETW + датчики, Dual-Sleep, Lock-Free)
**Статус:** TODO  
**Предполагаемый модуль:** `src/telemetry.rs`

- [ ] **Два уровня сна (Dual-Sleep):**
  1. Если HUD выключен (и `--settings` не открыт на превью HUD) — поток телеметрии и ETW-сессия физически не запущены (`Option<TelemetryEngine> == None`).
  2. Опция **«Авто-скрытие на рабочем столе»** (`hud_auto_hide_on_desktop`): отслеживать смену активного окна через `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` и ставить опрос датчиков/ETW на паузу, пока в фокусе нет 3D-приложения/игры (DXGI/Vulkan/fullscreen).
- [ ] **Разделение частот опроса:**
  - Быстрые метрики (FPS / Frametime / 1% Low через ETW `Microsoft-Windows-DXGI` / `D3D9` / `Dwm-Core`): каждые `250–500 мс`.
  - Медленные метрики (температура/частота/нагрузка CPU и GPU, RAM, обороты вентиляторов): каждые `1000–2000 мс`.
- [ ] **Lock-free двойная буферизация:**
  - Фиксированная структура `#[repr(C)] struct TelemetryFrame` только из примитивов (`f32`, `u32`, `u64`, без `String`/`Vec`).
  - Атомарная публикация через seqlock или двойной буфер без блокировок между потоком телеметрии и потоком рендера HUD.
- [ ] **Shared Memory для превью в `--settings`:**
  - Именованный сегмент `Local\EasilithTelemetryShm_<SessionId>` с тем же Protected DACL + High Integrity SDDL, что и у Named Pipe (`src/ipc.rs`), для zero-copy чтения живых метрик в редакторе HUD.
- [ ] **Точки интеграции:**
  - `src/modules.rs`: поле `telemetry_engine: Option<TelemetryEngine>` в `ModuleRegistry`.
  - `src/ipc.rs`: Shared Memory reader/writer и флаг активного превью от `--settings`.
  - `src/config.rs`: поля `enable_telemetry_module`, `telemetry_fast_interval_ms`, `telemetry_slow_interval_ms`, `hud_auto_hide_on_desktop`.
  - `src/settings_ui/`: новый вариант в `ModuleId` (`state.rs`) и отдельная страница модуля с интервалами опроса.

---

## 5. Реализовано (архивный чек-лист)

### On-Demand скриншоты (DXGI Desktop Duplication / Windows Graphics Capture)
**Статус:** Реализовано (`src/screenshots/`)
- [x] **Нулевой фон (On-Demand Drop):** активная сессия `IDXGIOutputDuplication` / WGC не удерживается в фоне — захват выполняется в эфемерном процессе с немедленным освобождением COM-объектов и `ipc::trim_process_working_set()`.
- [x] Поддержка `DXGI_OUTDUPL_DESC::Rotation`, форматов пикселей BGRA8/RGBA8/R10G10B10A2/HDR FP16 (с fallback на GDI) и интерактивного оверлея области с редактором аннотаций.
- [x] Сохранение в буфер обмена (`PNG` + `CF_DIB`) и атомарная запись в WebP/PNG/JPEG с проверкой родительских каталогов на symlink/reparse point.
- [x] При отключённом модуле (`enable_screenshots_module = false`) хоткеи скриншотов не регистрируются и не требуют `WH_KEYBOARD_LL`.

---

## Чек-лист при добавлении любого нового модуля
- [ ] Добавить только минимально необходимые Win32 feature-флаги в `Cargo.toml` (без лишних крейтов).
- [ ] Все новые поля в `AppConfig` (`src/config.rs`) объявить с `#[serde(default)]`, соблюдая правило TOML (скаляры до таблиц) и валидировать в `AppConfig::sanitize()`.
- [ ] Обновить `ActiveModulesSnapshot` и `WireEnvelope` в `src/ipc.rs` (скаляры строго до таблиц).
- [ ] При добавлении таблиц в `src/storage.rs` (схема v3+) задать жёсткие квоты/TTL и исключить сырые тики, BLOB-изображения и PII.
- [ ] Проверить `ModuleRegistry::reconcile` и `ModuleRegistry::drop`: потоки завершаются через `join`, все хэндлы/COM освобождаются, RAM возвращается к базовым 3–6 МБ.
- [ ] Проверить `0.0%` CPU в простое через Process Explorer / Task Manager и отсутствие утечек GDI/USER/Handles при многократном переключении модуля.
- [ ] Добавить юнит-тесты для не-Win32 логики модуля.
