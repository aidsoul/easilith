# Конфигурация Easilith

## 1. Файл и место хранения

Easilith хранит настройки в TOML-файле `config.toml`. Приложение сначала использует файл рядом с исполняемым файлом, а при его недоступности переходит в каталог пользователя.

| Приоритет | Путь | Условие выбора |
| --- | --- | --- |
| 1 | `<каталог easilith.exe>\config.toml` | Файл существует и является обычным файлом |
| 2 | `%APPDATA%\Easilith\config.toml` | Файл рядом с исполняемым файлом отсутствует, либо оба файла существуют, файл рядом с исполняемым файлом недоступен для записи, а каталог пользователя доступен |
| 3 | `<каталог easilith.exe>\config.toml` | Файла нет нигде: создаются значения по умолчанию рядом с исполняемым файлом |

Символические ссылки и файлы не обычного типа не используются. В этом случае применяются значения по умолчанию, а исходный файл не изменяется.

Файл имеет следующие ограничения и свойства:

- Максимальный размер: 256 КиБ. Файл больше этого размера не загружается, используется конфигурация по умолчанию, а исходный файл остаётся без изменений.
- Чтение и запись отклоняют символические ссылки и каталоги, содержащие reparse point. Проверка выполняется перед операцией и повторяется непосредственно перед атомарной заменой файла, чтобы сузить окно TOCTOU-состязания.
- Сохранение выполняется атомарно: данные записываются во временный файл, после чего временный файл заменяет целевой. При ошибке записи исходный файл не теряется.
- Если файл не существует, создаётся конфигурация со значениями по умолчанию.
- Если файл содержит ошибку синтаксиса, неверный тип значения или неизвестное перечисление, файл не применяется и не перезаписывается. Используются значения по умолчанию, а пользователю показывается предупреждение.

## 2. Формат и правила сериализации

Формат — TOML 0.8 в кодировке UTF-8. Все поля `AppConfig` имеют дефолтные значения, поэтому отсутствие поля в файле не сбрасывает остальную конфигурацию.

При сериализации `AppConfig` и IPC-конверта все скалярные поля объявляются до таблиц и массивов таблиц. Это требование библиотеки `toml`: сериализация скаляра после таблицы приводит к ошибке `ValueAfterTable`. В сгенерированном файле скалярные параметры идут первыми, затем таблицы `[hotkeys]` и `[chord_bindings]`, и в конце массив таблиц `[[launcher_aliases]]`. Пользователь может расположить таблицы в TOML иначе, но при перезаписи конфигурации приложение сохраняет этот порядок.

Любое поле с неверным типом, неизвестное значение перечисления или синтаксическая ошибка приводят к отказу загрузки всего файла. Частичного применения корректных полей при ошибке в одном поле не происходит.

## 3. Валидация и нормализация

Проверка и нормализация выполняются при загрузке и при каждом применении конфигурации. Числовые значения ограничиваются диапазонами; строки и списки очищаются от недопустимых символов и дубликатов; хоткеи канонизируются и дедуплицируются.

### 3.1 Числовые ограничения

| Параметр | Диапазон | По умолчанию |
| --- | --- | --- |
| `free_cursor_interval_ms` | 8..250 | 16 |
| `window_snap_distance_px` | 4..32 | 10 |
| `secondary_taskbar_idle_alpha` | 1..255 | 1 |
| `secondary_taskbar_leave_delay_ms` | не более 5000 | 200 |
| `screenshots_quality` | 50..100 | 90 |
| `screenshots_preview_duration_sec` | 0 или 2..15 | 5 |
| `screenshots_delay_sec` | не более 10 | 0 |
| `launcher_max_results` | 5..10 | 8 |
| `clipboard_history_max_items` | 5..100 | 25 |
| `clipboard_history_ttl_minutes` | 1..1440 | 60 |
| `clipboard_history_max_entry_bytes` | 256..65536 | 16384 |
| `chord_timeout_ms` | 500..5000 | 1500 |

Значение `screenshots_preview_duration_sec` равное нулю отключает предпросмотр. Значение `screenshots_delay_sec` равное нулю отключает отложенный захват. Ограничения применяются принудительно: значение вне диапазона заменяется ближайшим допустимым, а не отбрасывается.

### 3.2 Строки и списки

- `screenshots_dir` очищается от пробелов по краям, ограничивается 1024 байтами и не должен содержать управляющих символов. Некорректное значение очищается, что возвращает папку захвата по умолчанию.
- `skipped_update_version` очищается от пробелов по краям, ограничивается 64 байтами и не должен содержать управляющих символов.
- `alt_tab_monitor_id` и `secondary_taskbar_monitor_id` очищаются от пробелов по краям, ограничиваются 260 байтами и не должны содержать управляющих символов. Некорректный идентификатор очищается; если соответствующий режим требовал конкретный монитор, режим переключается на режим по умолчанию.
- `excluded_classes`, `window_memory_exclusions` и `process_killer_protected_exes`: максимум 256 элементов, значения обрезаются по краям, пустые и слишком длинные элементы отбрасываются, элементы с управляющими символами или прямыми слешами отбрасываются, дубликаты без учёта регистра удаляются.
- `launcher_folders` и `launcher_excluded_folders`: максимум 32 папки, нормализуются разделители `/ и \`, удаляется лишний завершающий слеш, запрещены сетевые пути с префиксом `\\`.
- `launcher_excluded_patterns`: нормализуются, ограничиваются 64 байтами на элемент, дубликаты без учёта регистра удаляются.
- `launcher_aliases`: максимум 64 записи; имя до 32 символов без пробелов и управляющих символов (дубликаты без учёта регистра отбрасываются), значение до 2048 символов, описание до 128 символов. Для `kind = "url"` допускаются только схемы `http://` и `https://`; переносы строк разрешены только для сниппетов (`snippet`).

### 3.3 Хоткеи и аккорды

- Строка хоткея и клавиши аккорда ограничена 64 байтами.
- В `[hotkeys]` обычные клавиши текста без модификатора отбрасываются, чтобы не перехватывать произвольный ввод (функциональные клавиши `F1`..`F24` и `PrintScreen` без модификатора допускаются).
- В `[chord_bindings]` для второго шага допускаются одиночные буквенно-цифровые клавиши, но запрещён `Escape` (служит для отмены).
- Каждое действие может быть назначено только одной комбинации, а каждая комбинация только одному действию. При конфликте лишняя запись отбрасывается.
- Ключи хоткеев, префикс `chord_prefix_hotkey` и ключи `[chord_bindings]` канонизируются.

## 4. Параметры

### 4.1 Включение модулей и общие настройки

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `enable_titlebar_gestures` | bool | true | Включает жесты средней кнопкой и колесом по заголовку окна |
| `enable_hotkeys` | bool | true | Включает глобальные горячие клавиши и аккорды |
| `enable_free_cursor_module` | bool | true | Включает свободный курсор |
| `enable_cursor_edge_smoothing` | bool | true | Включает сглаживание перехода курсора через стыки мониторов |
| `enable_alt_tab_module` | bool | true | Включает настройку позиции системного Alt+Tab |
| `enable_screenshots_module` | bool | true | Включает скриншоты и связанные хоткеи |
| `enable_image_viewer_module` | bool | true | Включает просмотрщик изображений |
| `enable_image_editor_module` | bool | true | Включает редактор изображений |
| `enable_launcher_module` | bool | true | Включает быстрый поиск |
| `enable_clipboard_history` | bool | false | Включает in-RAM историю буфера обмена (выкл. по умолчанию) |
| `enable_process_killer_module` | bool | true | Включает принудительное завершение процессов |
| `enable_window_snap_module` | bool | true | Включает прилипание и жесты окон |
| `enable_app_profiles_module` | bool | true | Включает профили приложений (правила по `.exe` в `windows.db`) |
| `remember_window_positions` | bool | true | Включает запоминание и восстановление позиций окон |
| `run_at_startup` | bool | true | Включает автозапуск с помощью планировщика заданий |
| `auto_create_start_menu_shortcuts` | bool | true | Включает создание ярлыков в меню «Пуск» |
| `auto_check_updates` | bool | true | Включает автоматическую проверку обновлений на GitHub Releases |
| `last_update_check_unix` | uint64 | 0 | Время последней проверки обновлений (Unix timestamp) |
| `skipped_update_version` | строка | пусто | Версия обновления, пропущенная пользователем |

Параметры включения модулей управляют динамической загрузкой и выгрузкой компонентов. Отключённый модуль не оставляет потоков, хуков, соединений с базой данных и окон.

### 4.2 Быстрый поиск, история буфера обмена и завершение процессов

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `launcher_folders` | массив строк | пусто | Дополнительные корневые папки для индексации файлов |
| `launcher_excluded_folders` | массив строк | пусто | Папки, которые не индексируются |
| `launcher_excluded_patterns` | массив строк | пусто | Шаблоны исключений имён и путей |
| `launcher_respect_gitignore` | bool | true | Учитывает `.gitignore` при индексации |
| `launcher_max_results` | uint8 | 8 | Максимальное число результатов, диапазон 5..10 |
| `launcher_index_recent` | bool | true | Включает недавние файлы в выдаче |
| `launcher_aliases` | массив таблиц | пусто | Пользовательские алиасы и сниппеты (`name`, `value`, `kind`, `description`) |
| `clipboard_history_max_items` | uint16 | 25 | Максимум текстовых записей в ОЗУ, диапазон 5..100 |
| `clipboard_history_ttl_minutes` | uint32 | 60 | Время жизни записи в минутах, диапазон 1..1440 |
| `clipboard_history_max_entry_bytes` | uint32 | 16384 | Максимальный размер одной записи в байтах, диапазон 256..65536 |
| `process_killer_show_toast` | bool | true | Показывать уведомление после завершения процесса |
| `process_killer_protected_exes` | массив строк | пусто | Дополнительный список защищённых `.exe` |

### 4.3 Просмотр и редактирование изображений

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `image_viewer_single_instance` | bool | true | Один окно просмотрщика вместо нескольких |
| `image_viewer_wheel_mode` | перечисление | `zoom` | Колесо мыши: масштаб или листание |
| `image_viewer_checkerboard` | bool | true | Показывает шахматную подложку для прозрачности |
| `image_viewer_gpu_accel` | bool | true | Аппаратное ускорение Direct2D на GPU в просмотрщике (при отключении — CPU/GDI) |
| `image_editor_cut_transparent` | bool | true | Заполняет вырезанные фрагменты прозрачностью |
| `image_editor_checkerboard` | bool | true | Показывает шахматную подложку в редакторе |
| `image_editor_gpu_accel` | bool | true | Аппаратное ускорение Direct2D на GPU в редакторе (при отключении — CPU/GDI) |
| `image_editor_launch_mode` | перечисление | `clipboard_or_blank` | Режим запуска редактора |
| `image_editor_default_format` | перечисление | `Png` | Формат по умолчанию для сохранения |

Режимы запуска редактора: `clipboard_or_blank`, `file_dialog`, `blank`.

### 4.4 Панели задач

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `enable_secondary_taskbar_fade` | bool | false | Включает прозрачность и появление второстепенных панелей задач |
| `secondary_taskbar_idle_alpha` | uint8 | 1 | Непрозрачность в простое, диапазон 1..255 |
| `secondary_taskbar_leave_delay_ms` | uint32 | 200 | Задержка перед возвратом к непрозрачному виду, максимум 5000 |
| `secondary_taskbar_monitor_mode` | перечисление | `AllSecondary` | Какие панели задач управлять |
| `secondary_taskbar_monitor_id` | строка | пусто | Идентификатор конкретного монитора для режима `SpecificMonitor` |

Режимы мониторов: `AllSecondary`, `AllMonitors`, `SpecificMonitor`.

### 4.5 Скриншоты

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `screenshots_dir` | строка | пусто | Корневая папка захвата; пусто означает `<каталог exe>\Screenshots` |
| `screenshots_folder_mode` | перечисление | `ByProcessAndMonth` | Схема вложенных папок |
| `screenshots_copy_to_clipboard` | bool | true | Копирует снимок в буфер обмена |
| `screenshots_format` | перечисление | `Png` | Формат сохранения |
| `screenshots_quality` | uint8 | 90 | Качество сжатия для WebP и JPEG, диапазон 50..100 |
| `screenshots_compression` | перечисление | `Balanced` | Степень сжатия файла без потери качества (`Fast`, `Balanced`, `Max`) |
| `screenshots_preview_duration_sec` | uint8 | 5 | Время показа предпросмотра; 0 отключает |
| `screenshots_delay_sec` | uint8 | 0 | Задержка захвата в секундах, максимум 10 |
| `screenshots_auto_qr_mode` | перечисление | `Suggest` | Автопоиск QR-кодов в миниатюре превью |

Схемы папок: `ByProcessAndMonth` создаёт `<корень>\<Процесс>\<ГГГГ-ММ>\`, `ByMonth` создаёт `<корень>\<Месяц.Год>\`. Если папка захвата недоступна для записи, используется резервная папка `Pictures\Screenshots` или `Documents\Screenshots`.

Форматы: `WebP`, `Png`, `Jpeg`. Качество применяется только к сжимаемым форматам. Уровень `screenshots_compression` управляет плотностью сжатия без ухудшения качества (`Fast` — минимальная задержка, `Balanced` — адаптивные фильтры/палитра PNG, Sharp YUV WebP и оптимизированные таблицы Хаффмана JPEG, `Max` — максимальное сжатие PNG/WebP и оптимизированные таблицы Хаффмана JPEG). Режимы автопоиска QR в превью: `Off` (выключен), `Suggest` (показать кнопку открытия ссылки или копирования), `AutoCopy` (автоматически копировать найденный текст/ссылку в буфер, ссылка открывается только по клику).

### 4.6 Жесты заголовка и свободный курсор

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `enable_middle_click_transfer` | bool | true | Включает перенос окна средней кнопкой |
| `enable_wheel_opacity` | bool | true | Включает изменение прозрачности колесом |
| `transfer_trigger` | строка | `MiddleClick` | Триггер переноса окна |
| `opacity_up_trigger` | строка | `WheelUp` | Триггер увеличения прозрачности |
| `opacity_down_trigger` | строка | `WheelDown` | Триггер уменьшения прозрачности |
| `free_cursor_interval_ms` | uint64 | 16 | Интервал проверки и восстановления захвата курсора, диапазон 8..250 |

Триггеры принимают мышиные действия и клавиатурные комбинации. Некорректная строка заменяется значением по умолчанию. Жесты активны только при включённом `enable_titlebar_gestures`.

### 4.7 Alt+Tab и позиции окон

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `alt_tab_mode` | перечисление | `System` | Позиция системного Alt+Tab |
| `alt_tab_monitor_id` | строка | пусто | Идентификатор монитора для режима `SpecificMonitor` |
| `remember_window_positions` | bool | true | Включает память позиций окон |
| `window_memory_restore_after_wake` | bool | true | Восстанавливает сохранённые позиции окон после пробуждения системы |

Режимы Alt+Tab: `System`, `CursorMonitor`, `AllMonitors`, `SpecificMonitor`.

### 4.8 Прилипание и жесты окон

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `window_snap_enabled` | bool | true | Включает прилипание внутри модуля |
| `window_snap_distance_px` | uint8 | 10 | Расстояние до края или окна, диапазон 4..32 |
| `window_snap_to_screen` | bool | true | Прилипает к краям мониторов |
| `window_snap_to_windows` | bool | true | Прилипает к соседним окнам |
| `window_snap_shift_bypass` | bool | true | Отключает прилипание при зажатой клавише Shift |
| `window_snap_modifier` | перечисление | `alt` | Модификатор для перетаскивания и изменения размера |
| `window_snap_lmb_action` | перечисление | `drag_window` | Действие левой кнопкой мыши |
| `window_snap_rmb_action` | перечисление | `resize_window` | Действие правой кнопкой мыши |
| `window_snap_mmb_action` | перечисление | `open_action_menu` | Действие средней кнопкой мыши |
| `window_snap_x1_action` | перечисление | `none` | Действие кнопкой X1 |
| `window_snap_x2_action` | перечисление | `none` | Действие кнопкой X2 |

Модификаторы: `alt`, `win`, `ctrl_alt`, `win_alt`.

Действия мыши: `none`, `drag_window`, `resize_window`, `open_action_menu`, `toggle_always_on_top`, `toggle_compact_borderless`, `center_window`, `lower_window`, `toggle_roll_window`, `minimize_other_windows`.

### 4.9 Исключения, хоткеи и аккорды

| Параметр | Тип | По умолчанию | Назначение |
| --- | --- | --- | --- |
| `enable_hotkey_chords` | bool | false | Включает префиксные аккорды (с подсказкой `Chord HUD`) |
| `chord_prefix_hotkey` | строка | `Ctrl+Alt+Space` | Префиксное сочетание для входа в режим аккорда |
| `chord_timeout_ms` | uint32 | 1500 | Таймаут ожидания второго шага аккорда, диапазон 500..5000 |
| `excluded_classes` | массив строк | четыре системных класса | Окна и процессы, которые не участвуют в управлении |
| `window_memory_exclusions` | массив строк | шесть системных процессов | Процессы, позиции которых не запоминаются |
| `hotkeys` | таблица | 23 сочетания | Сопоставление комбинации и действия |
| `chord_bindings` | таблица | 12 сочетаний | Сопоставление второй клавиши аккорда и действия |

Значения по умолчанию для `excluded_classes`: `Shell_TrayWnd`, `Shell_SecondaryTrayWnd`, `Progman`, `WorkerW`.

Значения по умолчанию для `window_memory_exclusions`: `explorer.exe`, `ApplicationFrameHost.exe`, `SearchHost.exe`, `ShellExperienceHost.exe`, `StartMenuExperienceHost.exe`, `TextInputHost.exe`.

## 5. Перечисления

| Тип | Допустимые значения в TOML |
| --- | --- |
| `AltTabPositionMode` | `System`, `CursorMonitor`, `AllMonitors`, `SpecificMonitor` |
| `TaskbarMonitorMode` | `AllSecondary`, `AllMonitors`, `SpecificMonitor` |
| `ScreenshotFormat` | `WebP`, `Png`, `Jpeg` |
| `ScreenshotCompression` | `Fast`, `Balanced`, `Max` |
| `ScreenshotFolderMode` | `ByProcessAndMonth`, `ByMonth` |
| `ImageViewerWheelMode` | `zoom`, `navigate` |
| `ImageEditorLaunchMode` | `clipboard_or_blank`, `file_dialog`, `blank` |
| `LauncherAliasKind` | `auto`, `url`, `path`, `command`, `snippet` |
| `SnapModifier` | `alt`, `win`, `ctrl_alt`, `win_alt` |
| `SnapMouseAction` | `none`, `drag_window`, `resize_window`, `open_action_menu`, `toggle_always_on_top`, `toggle_compact_borderless`, `center_window`, `lower_window`, `toggle_roll_window`, `minimize_other_windows` |

Имена перечислений чувствительны к регистру. Для типов без отдельного преобразования используется исходное имя варианта, для остальных применяется `snake_case`.

## 6. Хоткеи и аккорды

`hotkeys` — таблица, где ключ является сочетанием клавиш, а значение — действием (`CommandAction`, всего 40 вариантов):

- **Окна и курсор:** `ToggleFreeCursor`, `MoveToNextMonitor`, `MoveToPrevMonitor`, `SwapMonitorWindows`, `ToggleAlwaysOnTop`, `ToggleBorderlessFullscreen`, `ToggleCompactBorderless`, `MinimizeToTray`, `CenterWindow`, `LowerWindow`, `MinimizeOtherWindows`, `OpenWindowActionMenu`, `ToggleRollWindow`.
- **Сетка окон:** `TileLeftHalf`, `TileRightHalf`, `TileTopHalf`, `TileBottomHalf`, `TileTopLeftQuarter`, `TileTopRightQuarter`, `TileBottomLeftQuarter`, `TileBottomRightQuarter`, `TileLeftThird`, `TileCenterThird`, `TileRightThird`, `TileLeftTwoThirds`, `TileRightTwoThirds`, `TileCyclePreset`.
- **Скриншоты и инструменты:** `CaptureRegion`, `CaptureScreen`, `CaptureActiveWindow`, `CapturePin`, `CaptureOcr`, `CaptureQr`, `CaptureScrolling`, `TogglePinClickThrough`, `OpenScreenshotHistory`, `ToggleLauncher`, `OpenImageEditor`, `KillActiveProcess`, `KillProcessByClick`.

По умолчанию в `[hotkeys]` назначены следующие 23 сочетания:

| Сочетание | Действие |
| --- | --- |
| `Alt+Backquote` | `ToggleFreeCursor` |
| `Win+Shift+X` | `MoveToNextMonitor` |
| `Win+Shift+Z` | `MoveToPrevMonitor` |
| `Win+Shift+S` | `SwapMonitorWindows` |
| `Win+Shift+T` | `ToggleAlwaysOnTop` |
| `Win+Shift+B` | `ToggleBorderlessFullscreen` |
| `Win+Shift+M` | `MinimizeToTray` |
| `Win+Shift+C` | `CenterWindow` |
| `PrintScreen` | `CaptureRegion` |
| `Shift+PrintScreen` | `CaptureScreen` |
| `Alt+PrintScreen` | `CaptureActiveWindow` |
| `Ctrl+Shift+PrintScreen` | `CapturePin` |
| `Alt+Shift+PrintScreen` | `CaptureOcr` |
| `Ctrl+Alt+Shift+Q` | `CaptureQr` |
| `Ctrl+Alt+PrintScreen` | `CaptureScrolling` |
| `Ctrl+Alt+Shift+T` | `TogglePinClickThrough` |
| `Ctrl+PrintScreen` | `OpenScreenshotHistory` |
| `Win+F` | `ToggleLauncher` |
| `Win+Shift+E` | `OpenImageEditor` |
| `Win+Shift+A` | `OpenWindowActionMenu` |
| `Win+Shift+R` | `ToggleRollWindow` |
| `Ctrl+Alt+F4` | `KillActiveProcess` |
| `Win+Alt+F4` | `KillProcessByClick` |

По умолчанию в `[chord_bindings]` (при включённом `enable_hotkey_chords` и префиксе `Ctrl+Alt+Space`) назначены 12 клавиш: `T` (`ToggleAlwaysOnTop`), `B` (`ToggleBorderlessFullscreen`), `F` (`ToggleCompactBorderless`), `C` (`CenterWindow`), `M` (`MinimizeToTray`), `S` (`SwapMonitorWindows`), `N` (`MoveToNextMonitor`), `P` (`MoveToPrevMonitor`), `R` (`ToggleRollWindow`), `L` (`LowerWindow`), `O` (`MinimizeOtherWindows`), `G` (`TileCyclePreset`).

Действия сетки (`Tile*`), `ToggleCompactBorderless`, `LowerWindow` и `MinimizeOtherWindows` в `[hotkeys]` по умолчанию не назначены — их можно назначить вручную в настройках, через аккорды или как действия мыши в WindowSnap.

Сочетания обрабатываются со срабатыванием по нажатию и отпусканию, автоповтор при зажатии игнорируется. Если комбинация занята другой программой, приложение пытается использовать низкоуровневый перехват и один раз сообщает о конфликте.

## 7. Пример

Ниже приведён минимальный пример. Отсутствующие поля берутся значениями по умолчанию.

```toml
enable_screenshots_module = true
screenshots_format = "Png"
screenshots_quality = 90
screenshots_preview_duration_sec = 5
screenshots_auto_qr_mode = "Suggest"

enable_window_snap_module = true
window_snap_modifier = "alt"
window_snap_lmb_action = "drag_window"
window_snap_rmb_action = "resize_window"
window_snap_mmb_action = "open_action_menu"

[hotkeys]
"Win+F" = "ToggleLauncher"
"PrintScreen" = "CaptureRegion"
```

Полный набор значений приведён в файле `config.toml` в корне репозитория и в разделе 4 настоящего документа.

## 8. Изменения, сброс и резервное копирование

- Изменения в окне настроек применяются немедленно. Приложение пересобирает список активных модулей и обновляет хуки без перезапуска.
- Кнопка «По умолчанию» на странице модуля сбрасывает только параметры этого модуля, не затрагивая остальные.
- Сброс хоткеев для действия возвращает заводское сочетание и убирает конфликтующие записи.
- Перед редактированием `config.toml` рекомендуется сделать резервную копию. При ошибке разбора исходный файл сохраняется, поэтому восстановить прежние настройки можно из копии.
- Если конфигурация была отвергнута, приложение продолжает работу со значениями по умолчанию, но не перезаписывает проблемный файл автоматически.
