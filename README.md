<div align="center">

# Easilith

**Лёгкая нативная утилита для Windows 10/11 на чистом Rust и Win32 API**

Управление окнами, курсором, скриншотами, буфером обмена, панелями задач и быстрым поиском — без Electron, WebView2 и фоновой нагрузки.

[![Version](https://img.shields.io/badge/version-1.2.2-5865F2?style=flat-square)](https://github.com/aidsoul/easilith/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?style=flat-square&logo=windows&logoColor=white)](#требования)
[![Rust](https://img.shields.io/badge/Rust-Win32%20API%200.58-DEA584?style=flat-square&logo=rust&logoColor=1a1a1a)](#архитектура)
[![Footprint](https://img.shields.io/badge/daemon-3--6%20MB%20RAM%20%7C%200.0%25%20CPU-2EA043?style=flat-square)](#архитектура)
[![License: AGPL v3](https://img.shields.io/badge/license-AGPL--3.0-blue?style=flat-square)](LICENSE)

[Возможности](#возможности) · [Модули](#модули) · [Горячие клавиши](#горячие-клавиши) · [Скриншоты](#скриншоты) · [Установка](#установка-и-сборка) · [Конфигурация](#конфигурация) · [Архитектура](#архитектура)

<br />

<img src="docs/screenshots/settings-overview.png" alt="Easilith — обзор настроек" width="840" />

<sub>Единое нативное окно настроек в тёмной теме · <a href="#скриншоты">Все скриншоты ↓</a></sub>

</div>

---

<table>
  <tr>
    <td align="center" width="25%">
      <b>3–6 МБ RAM</b><br />
      <sub>Фоновый демон; UI и инструменты запускаются в эфемерных процессах и полностью освобождают память после закрытия</sub>
    </td>
    <td align="center" width="25%">
      <b>0.0% CPU в простое</b><br />
      <sub>Блокирующие системные ожидания (<code>GetMessageW</code>, <code>WaitForMultipleObjects</code>), без spin-poll и лишних таймеров</sub>
    </td>
    <td align="center" width="25%">
      <b>100% Rust + Win32</b><br />
      <sub>Один исполняемый файл <code>easilith.exe</code> без Electron, WebView2, Qt, egui, wgpu и async-рантаймов</sub>
    </td>
    <td align="center" width="25%">
      <b>14 модулей без UAC</b><br />
      <sub>Каждый модуль динамически загружается и выгружается; работает без прав администратора и без инъекций в систему</sub>
    </td>
  </tr>
</table>

---

## Возможности

### Окна и экран

- **Жесты заголовка окна** — средняя кнопка мыши переносит окно на следующий монитор с сохранением пропорций в рабочей области, колесо регулирует прозрачность (`64..255`).
- **Управление окнами, сетка и аккорды** — перенос между мониторами, обмен верхних окон, закрепление поверх всех, безрамочный полноэкранный и компактный режимы, центрирование, сворачивание в трей с восстановлением при выходе, размещение по сетке (половины, четверти, трети, 2/3, цикл пресетов) и префиксные аккорды с визуальной подсказкой `Chord HUD`.
- **WindowSnap (умное прилипание)** — магнитное прилипание к краям экранов и соседним окнам (Shift временно отключает), перетаскивание и изменение размера с модификатором мыши, сворачивание окна в заголовок (Roll), отправка на задний план и быстрое меню действий над окном.
- **Память позиций окон** — запоминание и восстановление координат с учётом топологии мониторов, пробуждения системы и DPI; список исключений в SQLite без персональных данных.
- **Профили приложений** — индивидуальные правила для `.exe`: авто-безрамочный режим, свободный курсор, исключения из WindowSnap и памяти позиций.
- **Свободный курсор** — освобождение курсора из `ClipCursor` в 3D-играх через невидимое окно-прослойку `EasilithFocusProxy` (`1×1`, `WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`) без сворачивания Borderless-игры; опциональное сглаживание перехода через стыки мониторов.
- **Переключатель Alt+Tab** — выбор монитора для системного Alt+Tab (`System`, `CursorMonitor`, `AllMonitors`, `SpecificMonitor`).
- **Панели задач** — автопрозрачность второстепенных (или всех) панелей задач и плавное появление при наведении курсора.

### Графика

- **Скриншоты** — захват области/окна, активного монитора, активного окна и длинный **скриншот с прокруткой (Scrolling Capture)**; отложенный захват (`0..10 с`) для контекстных меню и тултипов; форматы **PNG / WebP / JPEG**, схемы папок, копирование в буфер и мини-превью.
- **Закрепление поверх окон (Pin) и OCR** — эфемерное topmost-окно с зумом колесом, прозрачностью и сквозным режимом (**Click-through**); нативное распознавание текста через **WinRT OCR** с копированием результата; встроенная **лупа и пипетка** (`HEX` / `RGB`), доступная и как отдельный инструмент.
- **История скриншотов** — быстрая галерея поверх файловой системы без кэша миниатюр на диске (ленивое декодирование с LRU в ОЗУ — бережёт ресурс SSD).
- **Просмотрщик изображений** — быстрый нативный просмотрщик с поддержкой одиночного экземпляра, шахматной подложки, зума/листания колесом и регистрации файловых ассоциаций Windows.
- **Редактор изображений** — обрезка, вырезание и вставка фрагментов (включая прозрачность), аннотации, зум и пан, повороты, отражения и изменение размера холста.

### Поиск и инструменты

- **Быстрый поиск (`Win+F`)** — мгновенный поиск приложений, файлов, открытых окон, пользовательских алиасов и сниппетов; учёт `.gitignore`, встроенный калькулятор и конвертер, системные команды с префиксом `>`, фильтры `app:`, `file:`, `dir:`, `cb:`.
- **История буфера обмена** *(опционально, выкл. по умолчанию)* — буферизация текста **только в ОЗУ** с TTL, ограничением размера и принудительным занулением памяти при очистке; автоматическое игнорирование паролей и чувствительных форматов, поиск по префиксу `cb:` в лаунчере.
- **Завершение процессов** — принудительное закрытие зависших приложений горячей клавишей или в режиме «прицела» по клику на окно, со списком защищённых процессов.
- **Автообновления и портативность** — встроенная проверка и безопасная установка обновлений из GitHub Releases с верификацией SHA-256, настройка автозапуска и ярлыков меню «Пуск».

---

## Модули

Каждый модуль включается и выключается независимо в настройках. При отключении демон останавливает его потоки, снимает хуки, закрывает окна и соединения SQLite и вызывает `ipc::trim_process_working_set()`.

| Категория | Модуль | Ключ конфигурации | Режим |
| :--- | :--- | :--- | :---: |
| **Окна и экран** | Жесты заголовка окна | `enable_titlebar_gestures` | Фон |
| **Окна и экран** | Управление окнами | `enable_hotkeys` | Фон |
| **Окна и экран** | Память позиций окон | `remember_window_positions` | Фон |
| **Окна и экран** | Переключатель Alt+Tab | `enable_alt_tab_module` | Фон |
| **Окна и экран** | Панели задач | `enable_secondary_taskbar_fade` | Фон |
| **Окна и экран** | WindowSnap | `enable_window_snap_module` | Фон |
| **Окна и экран** | Профили приложений | `enable_app_profiles_module` | Фон |
| **Окна и экран** | Свободный курсор | `enable_free_cursor_module` | Фон |
| **Графика** | Скриншоты | `enable_screenshots_module` | По требованию |
| **Графика** | Просмотр изображений | `enable_image_viewer_module` | По требованию |
| **Графика** | Редактор изображений | `enable_image_editor_module` | По требованию |
| **Поиск и инструменты** | Быстрый поиск | `enable_launcher_module` | Фон |
| **Поиск и инструменты** | История буфера обмена | `enable_clipboard_history` | Фон *(выкл.)* |
| **Поиск и инструменты** | Завершение процессов | `enable_process_killer_module` | По требованию |

> Модули **«По требованию»** не удерживают фоновых DXGI/WGC-сессий и графических буферов — они запускаются в эфемерном дочернем процессе и полностью выгружаются после закрытия.

---

## Горячие клавиши

Все комбинации срабатывают без автоповтора и настраиваются в интерфейсе или в `config.toml`. При конфликте с другой программой используется низкоуровневый перехват (если возможно) с однократным уведомлением.

### Окна и курсор

| Сочетание | Действие | Описание |
| :--- | :--- | :--- |
| <kbd>Alt</kbd> + <kbd>`</kbd> | `ToggleFreeCursor` | Включить / выключить свободный курсор |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>X</kbd> | `MoveToNextMonitor` | Перенести активное окно на следующий монитор |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>Z</kbd> | `MoveToPrevMonitor` | Перенести активное окно на предыдущий монитор |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd> | `SwapMonitorWindows` | Поменять местами верхние окна мониторов |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>T</kbd> | `ToggleAlwaysOnTop` | Закрепить / открепить окно поверх всех |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>B</kbd> | `ToggleBorderlessFullscreen` | Переключить безрамочный полноэкранный режим |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>M</kbd> | `MinimizeToTray` | Скрыть активное окно в трей (восстанавливается при выходе) |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>C</kbd> | `CenterWindow` | Центрировать окно на текущем мониторе |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>A</kbd> | `OpenWindowActionMenu` | Открыть меню действий WindowSnap |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>R</kbd> | `ToggleRollWindow` | Свернуть / развернуть окно в заголовок |

### Скриншоты и инструменты

| Сочетание | Действие | Описание |
| :--- | :--- | :--- |
| <kbd>PrintScreen</kbd> | `CaptureRegion` | Интерактивный захват области или окна |
| <kbd>Shift</kbd> + <kbd>PrintScreen</kbd> | `CaptureScreen` | Снимок активного монитора |
| <kbd>Alt</kbd> + <kbd>PrintScreen</kbd> | `CaptureActiveWindow` | Снимок активного окна |
| <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>PrintScreen</kbd> | `CapturePin` | Захват и закрепление фрагмента поверх окон |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>PrintScreen</kbd> | `CaptureOcr` | Захват области и распознавание текста (WinRT OCR) |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>PrintScreen</kbd> | `CaptureScrolling` | Длинный скриншот с прокруткой |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>T</kbd> | `TogglePinClickThrough` | Сквозной режим для закреплённых фрагментов |
| <kbd>Ctrl</kbd> + <kbd>PrintScreen</kbd> | `OpenScreenshotHistory` | Открыть историю скриншотов |
| <kbd>Win</kbd> + <kbd>F</kbd> | `ToggleLauncher` | Открыть / закрыть быстрый поиск |
| <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>E</kbd> | `OpenImageEditor` | Открыть редактор изображений |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>F4</kbd> | `KillActiveProcess` | Принудительно завершить активный процесс |
| <kbd>Win</kbd> + <kbd>Alt</kbd> + <kbd>F4</kbd> | `KillProcessByClick` | Завершить окно по клику («прицел») |

<details>
<summary><b>Аккорды (Hotkey Chords), жесты мыши и действия сетки</b></summary>

<br />

- **Жесты заголовка:** средняя кнопка мыши переносит окно на следующий монитор, колесо меняет прозрачность.
- **WindowSnap (с модификатором <kbd>Alt</kbd> по умолчанию):** ЛКМ — перетаскивание, ПКМ — изменение размера, СКМ — меню действий, `X1`/`X2` — настраиваются.
- **Сетка и доп. действия (назначаются в настройках):** половины (`TileLeftHalf`, `TileRightHalf`, `TileTopHalf`, `TileBottomHalf`), четверти (`TileTopLeftQuarter` … `TileBottomRightQuarter`), трети и 2/3 (`TileLeftThird`, `TileCenterThird`, `TileRightThird`, `TileLeftTwoThirds`, `TileRightTwoThirds`), цикл пресетов (`TileCyclePreset`), а также `ToggleCompactBorderless`, `LowerWindow`, `MinimizeOtherWindows`.
- **Аккорды (`enable_hotkey_chords`):** префикс по умолчанию <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Space</kbd> (таймаут `1500 мс`), далее одна клавиша: `T` поверх всех, `B` безрамочный, `F` компактный безрамочный, `C` центр, `M` в трей, `S` обмен мониторов, `N`/`P` след./пред. монитор, `R` в заголовок, `L` на задний план, `O` свернуть остальные, `G` цикл сетки.

</details>

---

## Скриншоты

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/screenshots/settings-overview.png" alt="Обзор настроек" /><br />
      <sub><b>Обзор настроек</b></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/screenshots/settings-module-page.png" alt="Страница модуля" /><br />
      <sub><b>Страница настроек модуля</b></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/screenshots/launcher-search.png" alt="Быстрый поиск" /><br />
      <sub><b>Быстрый поиск (Win+F)</b></sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="33%">
      <img src="docs/screenshots/window-snap.png" alt="WindowSnap" /><br />
      <sub><b>WindowSnap и меню действий</b></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/screenshots/screenshot-region-capture.png" alt="Захват области" /><br />
      <sub><b>Захват области, лупа и пипетка</b></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/screenshots/screenshot-pinned-overlay.png" alt="Закреплённый фрагмент" /><br />
      <sub><b>Закрепление поверх окон (Pin)</b></sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="33%">
      <img src="docs/screenshots/screenshot-history.png" alt="История скриншотов" /><br />
      <sub><b>История скриншотов</b></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/screenshots/screenshot-editor.png" alt="Редактор аннотаций" /><br />
      <sub><b>Редактор изображений</b></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/screenshots/image-viewer.png" alt="Просмотрщик изображений" /><br />
      <sub><b>Просмотрщик изображений</b></sub>
    </td>
  </tr>
</table>

---

## Установка и сборка

### Требования

- **ОС:** Windows 10 или Windows 11 (`x64`).
- **Для сборки из исходников:** Rust toolchain (`x86_64-pc-windows-msvc`) и MSVC Build Tools (`link.exe`).
- **Для скриншотов и OCR:** DXGI Desktop Duplication, Windows Graphics Capture и WinRT OCR (при отсутствии поддержки задействуются резервные механизмы).

### Готовый релиз

Скачайте последний `easilith.exe` на странице [GitHub Releases](https://github.com/aidsoul/easilith/releases) и запустите — установка не требуется, все настройки сохраняются портативно.

### Сборка из исходников

```powershell
# Релизная сборка: opt-level = "z", LTO, strip, panic = "abort"
cargo build --release

# Запуск фонового демона
.\target\release\easilith.exe

# Открыть окно настроек
.\target\release\easilith.exe --settings
```

<details>
<summary><b>Все аргументы командной строки (CLI)</b></summary>

<br />

| Аргумент | Действие |
| :--- | :--- |
| `--autostart` | Применить/обновить автозапуск и тихо запустить демон |
| `--settings [--system]` | Открыть окно настроек (с `--system` — сразу на системной вкладке) |
| `--history` | Открыть историю скриншотов |
| `--shot-region` | Интерактивный захват области или окна |
| `--shot-screen` | Снимок активного монитора |
| `--shot-window [HWND]` | Снимок активного окна или окна по хэндлу |
| `--shot-pin [путь]` | Захват и закрепление фрагмента; с путём — закрепить файл |
| `--shot-ocr` | Захват области с распознаванием текста |
| `--shot-scroll` | Длинный скриншот с прокруткой |
| `--color-picker` | Запустить экранную пипетку |
| `--editor [путь]` | Открыть редактор изображений (опционально с файлом) |
| `--shot-editor <путь>` | Открыть редактор для конкретного скриншота |
| `--viewer [путь]` / `--shot-viewer <путь>` | Открыть просмотрщик изображений |
| `--kill-pick` | Запустить режим завершения процесса по клику |
| `--toast <severity> <ms> <action> <title> <msg>` | Показать всплывающее уведомление |
| `--log` | Включить файловую диагностику |
| `<путь>` | Открыть файл в просмотрщике (перетаскивание / «Открыть с помощью») |

</details>

---

## Конфигурация

Настройки хранятся в `config.toml`: сначала рядом с `easilith.exe` (портативный режим), а если каталог недоступен для записи — в `%APPDATA%\Easilith\config.toml`. Файл ограничен `256 КиБ`, проверяется на символические ссылки и reparse point, и записывается атомарно. При синтаксической ошибке исходный файл не перезаписывается.

```toml
enable_screenshots_module = true
screenshots_format = "Png"
screenshots_quality = 90

enable_window_snap_module = true
window_snap_modifier = "alt"

enable_clipboard_history = false

[hotkeys]
"Win+F" = "ToggleLauncher"
"PrintScreen" = "CaptureRegion"
```

> В TOML все скалярные параметры должны находиться **до** таблиц (`[hotkeys]`, `[chord_bindings]`, `[[launcher_aliases]]`). Полный справочник ключей, перечислений и правил валидации приведён в [docs/CONFIGURATION.md](docs/CONFIGURATION.md).

---

## Архитектура

### Модель процессов и IPC

- **Демон (`easilith.exe`)** — обслуживает иконку в трее, активные модули, глобальные хуки, цикл сообщений и защищённый IPC-сервер.
- **Эфемерные процессы** — окно настроек (`--settings`), галерея истории (`--history`), просмотрщик (`--viewer`), редактор (`--editor`), инструменты захвата и пипетка запускаются по запросу и полностью возвращают память, GDI- и USER-хэндлы системе сразу после закрытия.
- **Защищённый IPC** — Named Pipe с Protected DACL, High-Integrity SDDL и запретом удалённых подключений; кадрирование `u32 LE + TOML` до `256 КиБ`.
- **SQLite (`windows.db`, `launcher.db`)** — схема без персональных данных, BLOB-изображений и сырых тиков; дебаунс записи ~`1.2 с`, квоты и TTL (`≤ 1000` записей / `180` дней), `trusted_schema = OFF`, автовосстановление при повреждении.

### Ключевые инварианты

1. **Динамический жизненный цикл** — каждый модуль хранится как `Option<Controller>` в `ModuleRegistry`.
2. **Нулевая нагрузка в простое** — только нативные потоки и блокирующие системные ожидания.
3. **Zero-allocation hot paths** — хуки `WH_MOUSE_LL` / `WH_KEYBOARD_LL` не аллоцируют память, не берут мьютексов и не выполняют I/O, отправляя `Copy`-события через ограниченный `crossbeam-channel` (ёмкость `64`).
4. **Per-Monitor DPI v2 и RAII** — все координаты масштабируются через `GetDpiForWindow` / `AdjustWindowRectExForDpi`, GDI/USER-объекты освобождаются детерминированно в `Drop`.
5. **Безопасность путей и памяти** — проверка `FILE_ATTRIBUTE_REPARSE_POINT` на каждом уровне каталога, атомарные временные файлы (`CREATE_NEW`), зануление удаляемых записей буфера обмена в ОЗУ.

<details>
<summary><b>Структура исходного кода</b></summary>

```text
easilith/
├── Cargo.toml
├── build.rs                 # генерация иконок и Win32-манифеста (PerMonitorV2)
├── config.toml
├── docs/
│   ├── ARCHITECTURE.md      # подробное описание процессов, IPC, хуков и хранилища
│   ├── CONFIGURATION.md     # полный справочник параметров config.toml
│   └── screenshots/
└── src/
    ├── main.rs              # CLI, демон, цикл сообщений, режимы запуска
    ├── modules.rs           # ModuleRegistry: жизненный цикл модулей и хуков
    ├── ipc.rs               # защищённый Named Pipe, кадры, конверты, клиент
    ├── config/              # TOML, портативность, атомарная запись, санитизация, автозапуск
    ├── storage.rs           # windows.db (позиции окон, профили), квоты, TTL, восстановление
    ├── updater.rs           # проверка и установка релизов GitHub с проверкой SHA-256
    ├── monitors.rs          # перечисление мониторов, DPI, топология
    ├── window_ops.rs        # DWM-границы, безрамочный режим, прозрачность, сетка, перемещение
    ├── window_snap.rs       # магнитное прилипание, модификатор мыши, меню, Roll
    ├── window_memory.rs     # запоминание и восстановление позиций
    ├── window_filter.rs     # фильтрация окон и классов
    ├── app_profiles.rs      # правила поведения по имени .exe
    ├── hooks.rs             # WH_MOUSE_LL / WH_KEYBOARD_LL, ограниченный канал событий
    ├── cursor_guard.rs      # ClipCursor, окно-прослойка и сглаживание краёв
    ├── hotkeys.rs           # действия, аккорды и выполнение оконных операций
    ├── chord_hud.rs         # визуальная подсказка активного аккорда
    ├── alt_tab.rs           # позиция системного Alt+Tab по мониторам
    ├── secondary_taskbar.rs # автопрозрачность панелей задач
    ├── clipboard_history.rs # in-RAM история буфера обмена с TTL и занулением
    ├── process_killer.rs    # завершение зависших процессов по хоткею или клику
    ├── tray.rs              # иконка в трее и контекстное меню
    ├── shortcuts.rs         # ярлыки и горячие клавиши меню «Пуск»
    ├── diag_log.rs          # диагностический лог и кольцевой буфер
    ├── icon.rs              # процедурная генерация иконок
    ├── launcher/            # индекс, обход, иконки, оверлей, вычисления, алиасы, команды
    ├── screenshots/         # захват, прокрутка, таймер, история, IO, OCR, Pin, превью, редактор
    ├── image_viewer/        # просмотрщик, состояние, отрисовка, ассоциации Windows
    ├── settings_ui/         # единое окно настроек, страницы модулей, вкладки, состояние
    └── ui_common/           # канва, контролы, диалоги, иконки, меню, тема, уведомления
```

</details>

Подробнее об архитектуре, протоколе IPC и внутреннем устройстве — в [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Тестирование и планы

```powershell
cargo test
```

Юнит-тесты покрывают конфигурацию и санитизацию, парсинг и конфликты хоткеев, кадрирование IPC, миграцию и ограничения SQLite, индекс и вычисления быстрого поиска, операции редактора, историю буфера обмена, логику обновлений и WindowSnap.

Текущие планы развития (выбор языка и превью OCR, лёгкая запись области в GIF/MP4 через Windows Media Foundation, локализация RU/EN) ведутся в [TODO.md](TODO.md).

---

## Лицензия и автор

Распространяется под лицензией **GNU Affero General Public License v3.0** — см. [LICENSE](LICENSE).

**Автор:** [aidsoul](https://github.com/aidsoul) · `work-aidsoul@outlook.com`
