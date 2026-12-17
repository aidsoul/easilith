# Easilith

**Easilith** — легковесная нативная утилита для Windows 10/11 на чистом Rust и Win32 (`windows = "0.58"`, таргет `x86_64-pc-windows-msvc`). Управляет окнами, курсором, скриншотами и панелями задач во мультимониторных конфигурациях — без Electron, WebView2, HTML/CSS/JS и асинхронных рантаймов.

Целевые показатели демона: **3–6 МБ ОЗУ** и **0.0% CPU** в простое. Весь UI настроек выполняется в эфемерном дочернем процессе, поэтому при закрытии окна память, GDI и USER-ресурсы полностью освобождаются системой.

---

## Возможности

- **Жесты заголовка окна** — средняя кнопка мыши по заголовку переносит окно на следующий монитор по кругу с сохранением пропорциональной позиции в рабочей области; прокрутка колесом меняет прозрачность окна (`WS_EX_LAYERED`, `64..=255`).
- **Свободный курсор** — по горячей клавише освобождает курсор от `ClipCursor` и передаёт фокус невидимому окну-прослойке `EasilithFocusProxy` (`1x1`, `WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`), не сворачивая Borderless-окно игры и не блокируя сброс курсора через `SetCursorPos`.
- **Управление окнами** — горячие клавиши для переноса на мониторы, обмена окон между мониторами, закрепления поверх всех, безрамочного полноэкранного режима, центраизации и скрытия окна в трей с авто-восстановлением при выходе.
- **Переключатель Alt+Tab** — выбор монитора, на котором отображается системный Alt+Tab: `System`, `CursorMonitor`, `AllMonitors`, `SpecificMonitor`.
- **Память позиций окон** — запоминание и восстановление позиций окон с учётом топологии мониторов, список исключений.
- **Скриншоты** — снимок экрана, активного окна и интерактивной области, история, сохранение в буфер обмена, форматы WebP/PNG/JPEG, разные схемы папок, предпросмотр.
- **Панели задач** — авто-прозрачность второстепенных панелей задач и плавное появление при наведении, выбор мониторов (`AllSecondary`, `AllMonitors`, `SpecificMonitor`).
- **Просмотр изображений** — быстрый просмотр фото, одиночный инстанс, прокрутка для масштаба/листания, шахматная подложка.
- **Быстрый поиск** — индекс приложений и файлов, поиск по `Win+F`, уважение `.gitignore`, ограничение результатов, индекс недавних.
- **Редактор изображений** — обрезка, вырезание и перемещение фрагментов, аннотации, зум/пан, режим запуска (буфер/холст, выбор файла, чистый холст).
- **Прилипание и жесты окон (WindowSnap)** — магнитное прилипание к краям мониторов и соседних окон (`Shift` временно отключает), перетаскивание/изменение размера из любой точки окна с модификатором (`Alt`/`Win`/`Ctrl+Alt`/`Win+Alt`), сворачивание в заголовок, компактный безрамочный режим и контекстное меню действий над окном.

Все модули включаются/выключаются независимо: при выключении демон физически снимает хуки, останавливает потоки, освобождает окна и соединения с SQLite, после чего вызывает `ipc::trim_process_working_set()`.

### Модули

| Модуль | Ключ конфигурации | Что делает |
| :--- | :--- | :--- |
| Жесты заголовка окна | `enable_titlebar_gestures` | Средняя кнопка — перенос на монитор, колесо — прозрачность |
| Управление окнами | `enable_hotkeys` | Горячие клавиши управления окнами |
| Свободный курсор | `enable_free_cursor_module` | Освобождение курсора из захвата `ClipCursor` |
| Переключатель Alt+Tab | `enable_alt_tab_module` | Монитор для системного Alt+Tab |
| Память позиций окон | `remember_window_positions` | Запоминание позиций окон |
| Прилипание и жесты окон (WindowSnap) | `enable_window_snap_module` | Магнитное прилипание окон, модификатор + мышь, меню действий, сворачивание в заголовок |
| Скриншоты | `enable_screenshots_module` | Захват экрана/окна/области, история, буфер обмена |
| Панели задач | `enable_secondary_taskbar_fade` | Авто-прозрачность и появление панелей задач |
| Просмотр изображений | `enable_image_viewer_module` | Быстрый просмотр файлов |
| Быстрый поиск | `enable_launcher_module` | Поиск приложений и файлов (`Win+F`) |
| Редактор изображений | `enable_image_editor_module` | Аннотации, обрезка, вырезание, зум/пан |

---

## Горячие клавиши по умолчанию

| Комбинация | Действие (`CommandAction`) | Описание |
| :--- | :--- | :--- |
| `Alt + ~` (`VK_OEM_3`) | `ToggleFreeCursor` | Включить/выключить удержание свободного курсора |
| Средняя кнопка по заголовку | `MoveToNextMonitor` | Перенести окно под курсором на следующий монитор |
| Колесо мыши над заголовком | — | Изменить прозрачность окна |
| `Win + Shift + X` | `MoveToNextMonitor` | Перенести активное окно на следующий монитор |
| `Win + Shift + Z` | `MoveToPrevMonitor` | Перенести активное окно на предыдущий монитор |
| `Win + Shift + S` | `SwapMonitorWindows` | Поменять местами верхние окна двух мониторов |
| `Win + Shift + T` | `ToggleAlwaysOnTop` | Закрепить/открепить окно поверх всех |
| `Win + Shift + B` | `ToggleBorderlessFullscreen` | Переключить безрамочный полноэкранный режим |
| `Win + Shift + C` | `CenterWindow` | Центрировать активное окно на текущем мониторе |
| `Win + Shift + M` | `MinimizeToTray` | Скрыть активное окно (восстановление при выходе) |
| `PrintScreen` | `CaptureRegion` | Интерактивный захват области/окна |
| `Shift + PrintScreen` | `CaptureScreen` | Снимок активного монитора |
| `Alt + PrintScreen` | `CaptureActiveWindow` | Снимок активного окна |
| `Ctrl + PrintScreen` | `OpenScreenshotHistory` | Открыть историю скриншотов |
| `Win + F` | `ToggleLauncher` | Вкл/выкл быстрый поиск |
| `Win + Shift + E` | `OpenImageEditor` | Открыть редактор изображений |
| `Win + Shift + A` | `OpenWindowActionMenu` | Открыть меню действий WindowSnap для активного окна |
| `Win + Shift + R` | `ToggleRollWindow` | Свернуть/развернуть окно в заголовок (WindowSnap) |

Все хоткеи защищены от автоповтора при зажатии клавиши (edge-triggered по `WM_KEYDOWN` / `WM_KEYUP`). Комбинации можно переназначить в настройках или в `config.toml`.

---

## Сборка и запуск

Нужен Rust toolchain с таргетом `x86_64-pc-windows-msvc` (MSVC-Toolset в составе Visual Studio Build Tools).

```powershell
# Сборка релизного бинарника (LTO, `opt-level = "z"`, strip, `panic = "abort"`)
cargo build --release

# Запуск демона
.\target\release\easilith.exe

# Окно настроек (эфемерный процесс)
.\target\release\easilith.exe --settings
```

`--settings` открывает единственное окно настроек с разделом **Общие** (общие настройки и список всех модулей), **Хоткеи** и **Модули**; каждая настройка модуля лежит на отдельной странице модуля.

### Режимы запуска

| Аргумент | Действие |
| :--- | :--- |
| `--autostart` | Применить/обновить автозапуск (Task Scheduler) и запустить демон |
| `--settings` | Открыть окно настроек |
| `--history` | Открыть историю скриншотов |
| `--shot-region` | Захват интерактивной области |
| `--shot-screen` | Снимок активного монитора |
| `--shot-window <HWND>` | Снимок окна по хэндлу |
| `--editor [путь]` | Открыть редактор (при наличии пути — открыть файл) |
| `--shot-editor [путь]` | Открыть редактор вокруг скриншота |
| `--viewer <путь>` / `--shot-viewer <путь>` | Открыть просмотрщик изображений |
| `--toast <severity> <duration_ms> <action> <title> <message>` | Показать всплывающее уведомление |
| `<путь>` | Открыть файл в просмотрщике изображений (перетаскивание, «Открыть с помощью») |

---

## Конфигурация (`config.toml`)

Файл создаётся автоматически рядом с `easilith.exe` (при недоступности записи — например, в `Program Files` — используется fallback `%APPDATA%\Easilith\config.toml`), проверяется на симлинки/reparse point, ограничен по размеру (256 КБ) и санитизируется при загрузке. При ошибке разбора существующий файл не перезаписывается — используются значения по умолчанию и показывается предупреждающий тост.

```toml
# Включение модулей
enable_titlebar_gestures = true
enable_hotkeys = true
enable_free_cursor_module = true
enable_alt_tab_module = true
enable_screenshots_module = true
enable_image_viewer_module = true
enable_image_editor_module = true
enable_launcher_module = true
enable_secondary_taskbar_fade = true
enable_window_snap_module = true

# Жесты заголовка
enable_middle_click_transfer = true
enable_wheel_opacity = true
transfer_trigger = "MiddleClick"
opacity_up_trigger = "WheelUp"
opacity_down_trigger = "WheelDown"

# Свободный курсор
free_cursor_interval_ms = 16

# Прилипание и жесты окон (WindowSnap)
window_snap_enabled = true
window_snap_distance_px = 10
window_snap_to_screen = true
window_snap_to_windows = true
window_snap_shift_bypass = true
window_snap_modifier = "alt"                      # alt | win | ctrl_alt | win_alt
window_snap_lmb_action = "drag_window"            # none | drag_window | resize_window | open_action_menu | ...
window_snap_rmb_action = "resize_window"
window_snap_mmb_action = "open_action_menu"
window_snap_x1_action = "none"
window_snap_x2_action = "none"

# Скриншоты
screenshots_dir = ""
screenshots_folder_mode = "ByProcessAndMonth"     # или "ByMonth"
screenshots_copy_to_clipboard = true
screenshots_format = "Png"                        # WebP | Png | Jpeg
screenshots_quality = 90
screenshots_preview_duration_sec = 5

# Alt+Tab
alt_tab_mode = "System"                           # System | CursorMonitor | AllMonitors | SpecificMonitor
alt_tab_monitor_id = ""

# Панели задач
secondary_taskbar_idle_alpha = 1
secondary_taskbar_leave_delay_ms = 200
secondary_taskbar_monitor_mode = "AllSecondary"   # AllSecondary | AllMonitors | SpecificMonitor
secondary_taskbar_monitor_id = ""

# Просмотр/редактор
image_viewer_single_instance = true
image_viewer_wheel_mode = "zoom"                  # zoom | navigate
image_viewer_checkerboard = true
image_editor_cut_transparent = true
image_editor_checkerboard = true
image_editor_launch_mode = "clipboard_or_blank"   # clipboard_or_blank | file_dialog | blank
image_editor_default_format = "Png"

# Поиск
launcher_max_results = 8
launcher_index_recent = true
launcher_respect_gitignore = true
launcher_folders = []
launcher_excluded_folders = []
launcher_excluded_patterns = []

# Общее
run_at_startup = true
auto_create_start_menu_shortcuts = true
remember_window_positions = true
excluded_classes = ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Progman", "WorkerW"]
window_memory_exclusions = [
    "explorer.exe",
    "ApplicationFrameHost.exe",
    "SearchHost.exe",
    "ShellExperienceHost.exe",
    "StartMenuExperienceHost.exe",
    "TextInputHost.exe",
]

[hotkeys]
"Alt+Backquote" = "ToggleFreeCursor"
"Win+Shift+X" = "MoveToNextMonitor"
"Win+Shift+Z" = "MoveToPrevMonitor"
"Win+Shift+S" = "SwapMonitorWindows"
"Win+Shift+T" = "ToggleAlwaysOnTop"
"Win+Shift+B" = "ToggleBorderlessFullscreen"
"Win+Shift+M" = "MinimizeToTray"
"Win+Shift+C" = "CenterWindow"
"PrintScreen" = "CaptureRegion"
"Shift+PrintScreen" = "CaptureScreen"
"Alt+PrintScreen" = "CaptureActiveWindow"
"Ctrl+PrintScreen" = "OpenScreenshotHistory"
"Win+F" = "ToggleLauncher"
"Win+Shift+E" = "OpenImageEditor"
"Win+Shift+A" = "OpenWindowActionMenu"
"Win+Shift+R" = "ToggleRollWindow"
```

Значения, отсутствующие в файле, берутся из `AppConfig::default()`; числовые параметры прозрачности, интервалов и качества ограничиваются `AppConfig::sanitize()`.

---

## Архитектура

**«Единый бинарник, несколько режимов запуска»:**

- `easilith.exe` — фоновый демон на Win32: трей, активные модули, хуки, Named Pipe IPC-сервер, цикл `GetMessageW` и блокирующие ожидания. Процесс занимает 3–6 МБ и 0.0% CPU в простое.
- `easilith.exe --settings` — эфемерное окно настроек, общающееся с демоном через single-instance Named Pipe; после закрытия освобождает всю UI-память и GDI/USER-ресурсы.
- Тяжёлые окна инструментов (`--history`, `--viewer`, `--shot-editor`, `--shot-region`, `--shot-screen`, `--shot-window`, `--toast`) запускаются отдельными эфемерными дочерними процессами, чтобы закрытие немедленно освобождало декодированные кадры, буферы DIB/DIB и хэндлы.

```text
easilith/
├── Cargo.toml
├── build.rs
├── config.toml
└── src/
    ├── main.rs              # CLI-разбор (--settings, --history, --shot-*, --viewer, --toast), демон, GetMessageW
    ├── modules.rs           # ModuleRegistry: Option<Controller> на модуль, reconcile/drop, release ресурсов
    ├── ipc.rs               # Защищённый DACL + High-Integrity Named Pipe (Overlapped I/O), trim working set
    ├── monitors.rs          # EnumDisplayMonitors, EDID-имена, DPI монитора/окна
    ├── window_ops.rs        # DWMWA_EXTENDED_FRAME_BOUNDS, DPI-перенос, Borderless, прозрачность
    ├── hooks.rs             # WH_MOUSE_LL / WH_KEYBOARD_LL, bounded crossbeam-channel (64)
    ├── cursor_guard.rs      # GetClipCursor / ClipCursor(None) + ленивый FocusProxyWindow
    ├── hotkeys.rs           # Команды и исполнение оконных операций, разрешение корневого окна
    ├── alt_tab.rs           # Позиция системного Alt+Tab по мониторам
    ├── window_memory.rs     # Запоминание/восстановление позиций окон по топологии
    ├── window_snap.rs       # Прилипание окон, модификатор+мышь, меню действий над окном
    ├── secondary_taskbar.rs # Авто-прозрачность и плавное появление панелей задач
    ├── window_filter.rs     # Фильтрация окон/классов для жестов и памяти позиций
    ├── storage.rs           # SQLite (bounded квоты, TTL, без PII/BLOB/сырых тиков), дебаунс, recovery
    ├── config.rs            # TOML-конфиг, атомарная запись, AppData fallback, санитизация, автозапуск
    ├── tray.rs              # Системный трей и контекстное меню демона
    ├── shortcuts.rs         # Проверка/управление ярлыками и горячими клавишами Start Menu
    ├── launcher/            # Быстрый поиск: индекс, watcher, crawler, иконки, оверлей
    ├── screenshots/         # Скриншоты: захват (DXGI/WGC), история, IO, оверлей, превью, редактор, карта окон
    ├── image_viewer.rs      # Просмотрщик изображений
    ├── settings_ui/         # Эфемерное окно настроек: вкладки, страницы модулей, layout, state
    ├── ui_common.rs         # Общая палитра Win11 Dark, Canvas/SDF, шрифты, DWM, тосты
    └── icon.rs              # Процедурная иконка приложения (SDF 4x4 SSAA)
```

### Инварианты

1. **Динамическая загрузка/выгрузка.** Каждый модуль хранится как `Option<Controller>` в `ModuleRegistry`; при отключении демон снимает хуки, останавливает потоки, закрывает SQLite/соединения и освобождает `HWND`, затем вызывает `ipc::trim_process_working_set()`. On-demand модули не держат фоновые DXGI/WGC-сессии: кадр захватывается по хоткею и сразу освобождается.
2. **0.0% CPU в простое.** Только блокирующие системные ожидания (`GetMessageW`, `WaitForMultipleObjects`, `crossbeam-channel::Receiver::recv`) на нативных `std::thread` потоках; без spin-poll и без idle-таймеров 60/144 Гц.
3. **Zero-allocation hot paths.** В `WH_MOUSE_LL`/`WH_KEYBOARD_LL` нет аллокаций, мьютексов, `SendMessageW` и I/O; компактные `Copy`-события уходят через `try_send` в ограниченный канал (ёмкость 64). Буферы форматирования переиспользуются (`String::clear()` + `write!`).
4. **DPI v2.** Все координаты и размеры считаются через `GetDpiForWindow` / `GetDpiForMonitor` и масштабирование логических пикселей; hardcoded 96-DPI не используется. `WM_DPICHANGED` вызывает пересоздание шрифтов и пересчёт рамок через `AdjustWindowRectExForDpi`.
5. **TOML-правило.** В `WireEnvelope` и `AppConfig` все скалярные поля объявлены до `Option<Struct>`/map/таблиц (`toml` не сериализует скаляры после таблиц).
6. **Re-entrancy.** `RefCell<SharedSettingsCore>` не заимствуется через Win32-вызовы, способные синхронно диспетчеризовать вложенные сообщения (`CreateWindowExW`, `DestroyWindow`, `ShowWindow`, `SetForegroundWindow`, `SetWindowPos`, `SendMessageW`, `SetCapture`, `ReleaseCapture`, `IFileOpenDialog::Show`): данные вытаскиваются в локальные переменные, заимствование снимается, вызов выполняется.
7. **RAII.** GDI/USER-ресурсы (`UiFonts`, `Canvas`, `HICON`) освобождаются в `Drop`, включая `WM_DPICHANGED`.
8. **Безопасность.** Named Pipe, мьютексы и shared memory защищены Protected DACL + High-Integrity SDDL (`S:(ML;;NWNR;;;HI)`), `PIPE_REJECT_REMOTE_CLIENTS`, лимит фрейма 256 КБ. Пути пользователя валидируются против symlink/reparse point и TOCTOU-состязаний. SQLite строго ограничен квотами/TTL, без PII, BLOB-изображений и сырых телеметрических тиков.
9. **SQLite.** Схема v2 без PII (без сырых `exe_path` и заголовков окон), ограничения памяти (`cache_size`, `mmap_size`, WAL), дебаунс-батчинг записей (~1.2 с), `trusted_schema = OFF` и автовосстановление при повреждении БД.

---

## Требования

- Windows 10/11 (x64).
- Rust toolchain с таргетом `x86_64-pc-windows-msvc`.
- Для сборки — MSVC Build Tools (linker `link.exe`).

## Авторы

- **aidsoul** — [GitHub](https://github.com/aidsoul) · `work-aidsoul@outlook.com`
