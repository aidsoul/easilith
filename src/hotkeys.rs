use crate::cursor_guard::CursorGuard;
use crate::monitors::{enumerate_monitors_fast, get_monitor_for_window, MonitorDescriptor};
use crate::window_ops::{
    center_window_on_current_monitor, find_topmost_window_on_monitor, is_valid_target_window,
    lower_window, minimize_other_windows, move_window_between_monitors,
    move_window_to_adjacent_monitor, toggle_always_on_top, GridSlot, WindowStateTracker,
};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LCONTROL,
    VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_OEM_1, VK_OEM_2, VK_OEM_3,
    VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD,
    VK_OEM_PLUS, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, WindowFromPoint, GA_ROOT,
};

pub const MOD_CTRL: u8 = 1 << 0;
pub const MOD_ALT: u8 = 1 << 1;
pub const MOD_SHIFT: u8 = 1 << 2;
pub const MOD_WIN: u8 = 1 << 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CommandAction {
    ToggleFreeCursor,
    MoveToNextMonitor,
    MoveToPrevMonitor,
    SwapMonitorWindows,
    ToggleAlwaysOnTop,
    ToggleBorderlessFullscreen,
    MinimizeToTray,
    CenterWindow,
    CaptureScreen,
    CaptureActiveWindow,
    CaptureRegion,
    CapturePin,
    CaptureOcr,
    CaptureQr,
    CaptureScrolling,
    OpenScreenshotHistory,
    ToggleLauncher,
    OpenImageEditor,
    ToggleCompactBorderless,
    LowerWindow,
    MinimizeOtherWindows,
    OpenWindowActionMenu,
    ToggleRollWindow,
    TileLeftHalf,
    TileRightHalf,
    TileTopHalf,
    TileBottomHalf,
    TileTopLeftQuarter,
    TileTopRightQuarter,
    TileBottomLeftQuarter,
    TileBottomRightQuarter,
    TileLeftThird,
    TileCenterThird,
    TileRightThird,
    TileLeftTwoThirds,
    TileRightTwoThirds,
    TileCyclePreset,
    TogglePinClickThrough,
    KillActiveProcess,
    KillProcessByClick,
}

impl CommandAction {
    pub const ALL: [CommandAction; 40] = [
        CommandAction::ToggleFreeCursor,
        CommandAction::MoveToNextMonitor,
        CommandAction::MoveToPrevMonitor,
        CommandAction::SwapMonitorWindows,
        CommandAction::ToggleAlwaysOnTop,
        CommandAction::ToggleBorderlessFullscreen,
        CommandAction::MinimizeToTray,
        CommandAction::CenterWindow,
        CommandAction::CaptureScreen,
        CommandAction::CaptureActiveWindow,
        CommandAction::CaptureRegion,
        CommandAction::OpenScreenshotHistory,
        CommandAction::ToggleLauncher,
        CommandAction::OpenImageEditor,
        CommandAction::ToggleCompactBorderless,
        CommandAction::LowerWindow,
        CommandAction::MinimizeOtherWindows,
        CommandAction::OpenWindowActionMenu,
        CommandAction::ToggleRollWindow,
        CommandAction::CapturePin,
        CommandAction::CaptureOcr,
        CommandAction::TileLeftHalf,
        CommandAction::TileRightHalf,
        CommandAction::TileTopHalf,
        CommandAction::TileBottomHalf,
        CommandAction::TileTopLeftQuarter,
        CommandAction::TileTopRightQuarter,
        CommandAction::TileBottomLeftQuarter,
        CommandAction::TileBottomRightQuarter,
        CommandAction::TileLeftThird,
        CommandAction::TileCenterThird,
        CommandAction::TileRightThird,
        CommandAction::TileLeftTwoThirds,
        CommandAction::TileRightTwoThirds,
        CommandAction::TileCyclePreset,
        CommandAction::CaptureScrolling,
        CommandAction::TogglePinClickThrough,
        CommandAction::KillActiveProcess,
        CommandAction::KillProcessByClick,
        CommandAction::CaptureQr,
    ];

    pub const fn index(self) -> usize {
        match self {
            CommandAction::ToggleFreeCursor => 0,
            CommandAction::MoveToNextMonitor => 1,
            CommandAction::MoveToPrevMonitor => 2,
            CommandAction::SwapMonitorWindows => 3,
            CommandAction::ToggleAlwaysOnTop => 4,
            CommandAction::ToggleBorderlessFullscreen => 5,
            CommandAction::MinimizeToTray => 6,
            CommandAction::CenterWindow => 7,
            CommandAction::CaptureScreen => 8,
            CommandAction::CaptureActiveWindow => 9,
            CommandAction::CaptureRegion => 10,
            CommandAction::OpenScreenshotHistory => 11,
            CommandAction::ToggleLauncher => 12,
            CommandAction::OpenImageEditor => 13,
            CommandAction::ToggleCompactBorderless => 14,
            CommandAction::LowerWindow => 15,
            CommandAction::MinimizeOtherWindows => 16,
            CommandAction::OpenWindowActionMenu => 17,
            CommandAction::ToggleRollWindow => 18,
            CommandAction::CapturePin => 19,
            CommandAction::CaptureOcr => 20,
            CommandAction::TileLeftHalf => 21,
            CommandAction::TileRightHalf => 22,
            CommandAction::TileTopHalf => 23,
            CommandAction::TileBottomHalf => 24,
            CommandAction::TileTopLeftQuarter => 25,
            CommandAction::TileTopRightQuarter => 26,
            CommandAction::TileBottomLeftQuarter => 27,
            CommandAction::TileBottomRightQuarter => 28,
            CommandAction::TileLeftThird => 29,
            CommandAction::TileCenterThird => 30,
            CommandAction::TileRightThird => 31,
            CommandAction::TileLeftTwoThirds => 32,
            CommandAction::TileRightTwoThirds => 33,
            CommandAction::TileCyclePreset => 34,
            CommandAction::CaptureScrolling => 35,
            CommandAction::TogglePinClickThrough => 36,
            CommandAction::KillActiveProcess => 37,
            CommandAction::KillProcessByClick => 38,
            CommandAction::CaptureQr => 39,
        }
    }

    #[inline]
    pub const fn is_screenshot_action(self) -> bool {
        matches!(
            self,
            CommandAction::CaptureScreen
                | CommandAction::CaptureActiveWindow
                | CommandAction::CaptureRegion
                | CommandAction::CapturePin
                | CommandAction::CaptureOcr
                | CommandAction::CaptureQr
                | CommandAction::CaptureScrolling
                | CommandAction::OpenScreenshotHistory
                | CommandAction::TogglePinClickThrough
        )
    }

    #[inline]
    pub const fn is_window_action(self) -> bool {
        matches!(
            self,
            CommandAction::MoveToNextMonitor
                | CommandAction::MoveToPrevMonitor
                | CommandAction::SwapMonitorWindows
                | CommandAction::ToggleAlwaysOnTop
                | CommandAction::ToggleBorderlessFullscreen
                | CommandAction::MinimizeToTray
                | CommandAction::CenterWindow
        )
    }

    #[inline]
    pub const fn is_window_snap_action(self) -> bool {
        matches!(
            self,
            CommandAction::ToggleCompactBorderless
                | CommandAction::LowerWindow
                | CommandAction::MinimizeOtherWindows
                | CommandAction::OpenWindowActionMenu
                | CommandAction::ToggleRollWindow
        )
    }

    #[inline]
    pub const fn is_process_killer_action(self) -> bool {
        matches!(
            self,
            CommandAction::KillActiveProcess | CommandAction::KillProcessByClick
        )
    }

    #[inline]
    pub const fn is_tiling_action(self) -> bool {
        matches!(
            self,
            CommandAction::TileLeftHalf
                | CommandAction::TileRightHalf
                | CommandAction::TileTopHalf
                | CommandAction::TileBottomHalf
                | CommandAction::TileTopLeftQuarter
                | CommandAction::TileTopRightQuarter
                | CommandAction::TileBottomLeftQuarter
                | CommandAction::TileBottomRightQuarter
                | CommandAction::TileLeftThird
                | CommandAction::TileCenterThird
                | CommandAction::TileRightThird
                | CommandAction::TileLeftTwoThirds
                | CommandAction::TileRightTwoThirds
                | CommandAction::TileCyclePreset
        )
    }

    #[inline]
    pub const fn screenshot_bit(self) -> Option<u16> {
        match self {
            CommandAction::CaptureScreen => Some(1 << 0),
            CommandAction::CaptureActiveWindow => Some(1 << 1),
            CommandAction::CaptureRegion => Some(1 << 2),
            CommandAction::OpenScreenshotHistory => Some(1 << 3),
            CommandAction::CapturePin => Some(1 << 4),
            CommandAction::CaptureOcr => Some(1 << 5),
            CommandAction::CaptureScrolling => Some(1 << 6),
            CommandAction::TogglePinClickThrough => Some(1 << 7),
            CommandAction::CaptureQr => Some(1 << 8),
            _ => None,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            CommandAction::ToggleFreeCursor => "Свободный курсор",
            CommandAction::MoveToNextMonitor => "Окно на следующий монитор",
            CommandAction::MoveToPrevMonitor => "Окно на предыдущий монитор",
            CommandAction::SwapMonitorWindows => "Обмен окон между мониторами",
            CommandAction::ToggleAlwaysOnTop => "Поверх всех окон",
            CommandAction::ToggleBorderlessFullscreen => "Безрамочный режим",
            CommandAction::MinimizeToTray => "Скрыть активное окно в трей",
            CommandAction::CenterWindow => "Центрировать окно на мониторе",
            CommandAction::CaptureScreen => "Снимок активного монитора",
            CommandAction::CaptureActiveWindow => "Снимок активного окна",
            CommandAction::CaptureRegion => "Интерактивный захват (окно / область)",
            CommandAction::CapturePin => "Закрепить фрагмент на экране (Pin)",
            CommandAction::CaptureOcr => "Распознать текст с экрана (OCR)",
            CommandAction::CaptureQr => "Распознать QR-код с экрана",
            CommandAction::CaptureScrolling => "Скриншот с прокруткой (Scrolling)",
            CommandAction::TogglePinClickThrough => "Сквозной режим закреплённых (Click-through)",
            CommandAction::OpenScreenshotHistory => "История скриншотов",
            CommandAction::ToggleLauncher => "Быстрый поиск",
            CommandAction::OpenImageEditor => "Открыть редактор изображений",
            CommandAction::ToggleCompactBorderless => "Безрамочный режим (компактно)",
            CommandAction::LowerWindow => "Отправить окно на задний план",
            CommandAction::MinimizeOtherWindows => "Свернуть все остальные окна",
            CommandAction::OpenWindowActionMenu => "Меню действий окна",
            CommandAction::ToggleRollWindow => "Свернуть окно в заголовок",
            CommandAction::TileLeftHalf => "Сетка: левая половина",
            CommandAction::TileRightHalf => "Сетка: правая половина",
            CommandAction::TileTopHalf => "Сетка: верхняя половина",
            CommandAction::TileBottomHalf => "Сетка: нижняя половина",
            CommandAction::TileTopLeftQuarter => "Сетка: верхний левый угол",
            CommandAction::TileTopRightQuarter => "Сетка: верхний правый угол",
            CommandAction::TileBottomLeftQuarter => "Сетка: нижний левый угол",
            CommandAction::TileBottomRightQuarter => "Сетка: нижний правый угол",
            CommandAction::TileLeftThird => "Сетка: левая треть",
            CommandAction::TileCenterThird => "Сетка: центральная треть",
            CommandAction::TileRightThird => "Сетка: правая треть",
            CommandAction::TileLeftTwoThirds => "Сетка: левые 2/3",
            CommandAction::TileRightTwoThirds => "Сетка: правые 2/3",
            CommandAction::TileCyclePreset => "Сетка: следующий пресет",
            CommandAction::KillActiveProcess => "Завершить активный процесс",
            CommandAction::KillProcessByClick => "Завершить окно по клику (прицел)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyBinding {
    pub modifiers: u8,
    pub vk: u16,
}

impl HotkeyBinding {
    #[inline]
    pub const fn pack(self) -> u32 {
        ((self.modifiers as u32) << 16) | (self.vk as u32)
    }

    /// Converts modifier flags into Win32 `RegisterHotKey` flags (`MOD_ALT | MOD_CONTROL | MOD_SHIFT | MOD_WIN | MOD_NOREPEAT`).
    #[inline]
    pub const fn to_win32_register_modifiers(self) -> u32 {
        let mut flags = 0x4000u32; // MOD_NOREPEAT
        if (self.modifiers & MOD_ALT) != 0 {
            flags |= 0x0001; // MOD_ALT
        }
        if (self.modifiers & MOD_CTRL) != 0 {
            flags |= 0x0002; // MOD_CONTROL
        }
        if (self.modifiers & MOD_SHIFT) != 0 {
            flags |= 0x0004; // MOD_SHIFT
        }
        if (self.modifiers & MOD_WIN) != 0 {
            flags |= 0x0008; // MOD_WIN
        }
        flags
    }

    #[inline]
    pub const fn is_modifier_vk(vk: u16) -> bool {
        vk == VK_SHIFT.0
            || vk == VK_LSHIFT.0
            || vk == VK_RSHIFT.0
            || vk == VK_CONTROL.0
            || vk == VK_LCONTROL.0
            || vk == VK_RCONTROL.0
            || vk == VK_MENU.0
            || vk == VK_LMENU.0
            || vk == VK_RMENU.0
            || vk == VK_LWIN.0
            || vk == VK_RWIN.0
    }

    /// Prevents binding bare typing keys (e.g. `A`, `Space`, `Enter`) as globally swallowed hotkeys.
    /// Allows any modifier combination, bare function keys (`F1`–`F24`), or `PrintScreen`.
    #[inline]
    pub const fn is_allowed_global(self) -> bool {
        self.vk != 0
            && (self.modifiers != 0
                || (self.vk >= 0x70 && self.vk <= 0x87)
                || self.vk == VK_SNAPSHOT.0)
    }

    /// Allows any non-Escape key (including bare typing keys) as the second press of a chord,
    /// since it is only intercepted transiently while the chord prefix is armed.
    #[inline]
    pub const fn is_allowed_chord_key(self) -> bool {
        self.vk != 0 && self.vk != VK_ESCAPE.0
    }

    pub fn parse(spec: &str) -> Option<Self> {
        Self::parse_raw(spec).filter(|b| b.is_allowed_global())
    }

    pub fn parse_chord_key(spec: &str) -> Option<Self> {
        Self::parse_raw(spec).filter(|b| b.is_allowed_chord_key())
    }

    fn parse_raw(spec: &str) -> Option<Self> {
        let mut modifiers = 0u8;
        let mut key_vk: Option<u16> = None;

        for token in spec.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            if token.eq_ignore_ascii_case("win")
                || token.eq_ignore_ascii_case("super")
                || token.eq_ignore_ascii_case("meta")
            {
                modifiers |= MOD_WIN;
            } else if token.eq_ignore_ascii_case("ctrl") || token.eq_ignore_ascii_case("control") {
                modifiers |= MOD_CTRL;
            } else if token.eq_ignore_ascii_case("alt") {
                modifiers |= MOD_ALT;
            } else if token.eq_ignore_ascii_case("shift") {
                modifiers |= MOD_SHIFT;
            } else {
                let vk = parse_key_token(token)?;
                if key_vk.replace(vk).is_some() {
                    return None;
                }
            }
        }

        key_vk.map(|vk| Self { modifiers, vk })
    }

    pub fn format_canonical(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        push_modifier_tokens(self.modifiers, &mut parts);
        parts.push(format_vk_token(self.vk));
        parts.join("+")
    }

    /// User-friendly representation for UI keycaps and notices (e.g. `Alt+\`` instead of `Alt+Backquote`).
    pub fn format_display(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        push_modifier_tokens(self.modifiers, &mut parts);
        parts.push(format_vk_display(self.vk));
        parts.join("+")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerInput {
    MouseMiddle,
    MouseRight,
    MouseLeft,
    MouseX1,
    MouseX2,
    WheelUp,
    WheelDown,
    Key(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TitlebarTrigger {
    pub modifiers: u8,
    pub input: TriggerInput,
}

impl TitlebarTrigger {
    #[inline]
    pub const fn new(modifiers: u8, input: TriggerInput) -> Self {
        Self { modifiers, input }
    }

    /// Packs trigger into a lock-free `u32`: `[kind: 8][modifiers: 8][vk: 16]`.
    #[inline]
    pub const fn pack(self) -> u32 {
        let (kind, vk): (u32, u32) = match self.input {
            TriggerInput::MouseMiddle => (1, 0),
            TriggerInput::MouseRight => (2, 0),
            TriggerInput::MouseLeft => (3, 0),
            TriggerInput::MouseX1 => (4, 0),
            TriggerInput::MouseX2 => (5, 0),
            TriggerInput::WheelUp => (6, 0),
            TriggerInput::WheelDown => (7, 0),
            TriggerInput::Key(code) => (8, code as u32),
        };
        (kind << 24) | ((self.modifiers as u32) << 16) | (vk & 0xFFFF)
    }

    #[inline]
    pub const fn unpack(packed: u32) -> Option<Self> {
        let kind = (packed >> 24) & 0xFF;
        let modifiers = ((packed >> 16) & 0xFF) as u8;
        let vk = (packed & 0xFFFF) as u16;
        let input = match kind {
            1 => TriggerInput::MouseMiddle,
            2 => TriggerInput::MouseRight,
            3 => TriggerInput::MouseLeft,
            4 => TriggerInput::MouseX1,
            5 => TriggerInput::MouseX2,
            6 => TriggerInput::WheelUp,
            7 => TriggerInput::WheelDown,
            8 if vk != 0 => TriggerInput::Key(vk),
            _ => return None,
        };
        Some(Self { modifiers, input })
    }

    pub fn parse(spec: &str) -> Option<Self> {
        let mut modifiers = 0u8;
        let mut input: Option<TriggerInput> = None;

        for token in spec.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            if token.eq_ignore_ascii_case("win")
                || token.eq_ignore_ascii_case("super")
                || token.eq_ignore_ascii_case("meta")
            {
                modifiers |= MOD_WIN;
            } else if token.eq_ignore_ascii_case("ctrl") || token.eq_ignore_ascii_case("control") {
                modifiers |= MOD_CTRL;
            } else if token.eq_ignore_ascii_case("alt") {
                modifiers |= MOD_ALT;
            } else if token.eq_ignore_ascii_case("shift") {
                modifiers |= MOD_SHIFT;
            } else {
                if input.is_some() {
                    return None;
                }
                input = Some(parse_trigger_input(token)?);
            }
        }

        let inp = input?;
        if inp == TriggerInput::MouseLeft && modifiers == 0 {
            return None;
        }
        Some(Self {
            modifiers,
            input: inp,
        })
    }

    /// Canonical ASCII representation stored in `config.toml`.
    pub fn format_canonical(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        push_modifier_tokens(self.modifiers, &mut parts);
        let tail = match self.input {
            TriggerInput::MouseMiddle => "MiddleClick".into(),
            TriggerInput::MouseRight => "RightClick".into(),
            TriggerInput::MouseLeft => "LeftClick".into(),
            TriggerInput::MouseX1 => "MouseX1".into(),
            TriggerInput::MouseX2 => "MouseX2".into(),
            TriggerInput::WheelUp => "WheelUp".into(),
            TriggerInput::WheelDown => "WheelDown".into(),
            TriggerInput::Key(vk) => format_vk_token(vk),
        };
        parts.push(tail);
        parts.join("+")
    }

    /// Concise localized representation shown on Settings keycap buttons.
    pub fn format_display(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        push_modifier_tokens(self.modifiers, &mut parts);
        let tail = match self.input {
            TriggerInput::MouseMiddle => "СКМ".into(),
            TriggerInput::MouseRight => "ПКМ".into(),
            TriggerInput::MouseLeft => "ЛКМ".into(),
            TriggerInput::MouseX1 => "Mouse4".into(),
            TriggerInput::MouseX2 => "Mouse5".into(),
            TriggerInput::WheelUp => "Колесо ↑".into(),
            TriggerInput::WheelDown => "Колесо ↓".into(),
            TriggerInput::Key(vk) => format_vk_display(vk),
        };
        parts.push(tail);
        parts.join("+")
    }
}

fn push_modifier_tokens(modifiers: u8, parts: &mut Vec<String>) {
    if (modifiers & MOD_WIN) != 0 {
        parts.push("Win".into());
    }
    if (modifiers & MOD_CTRL) != 0 {
        parts.push("Ctrl".into());
    }
    if (modifiers & MOD_ALT) != 0 {
        parts.push("Alt".into());
    }
    if (modifiers & MOD_SHIFT) != 0 {
        parts.push("Shift".into());
    }
}

fn parse_trigger_input(token: &str) -> Option<TriggerInput> {
    match token.to_ascii_lowercase().as_str() {
        "middle" | "middleclick" | "mmb" | "mbutton" | "скм" => Some(TriggerInput::MouseMiddle),
        "right" | "rightclick" | "rmb" | "rbutton" | "пкм" => Some(TriggerInput::MouseRight),
        "left" | "leftclick" | "lmb" | "lbutton" | "лкм" => Some(TriggerInput::MouseLeft),
        "x1" | "xbutton1" | "mousex1" | "mouse4" | "mb4" => Some(TriggerInput::MouseX1),
        "x2" | "xbutton2" | "mousex2" | "mouse5" | "mb5" => Some(TriggerInput::MouseX2),
        "wheelup" | "scrollup" | "wheel+" => Some(TriggerInput::WheelUp),
        "wheeldown" | "scrolldown" | "wheel-" => Some(TriggerInput::WheelDown),
        _ => parse_key_token(token).map(TriggerInput::Key),
    }
}

fn parse_key_token(token: &str) -> Option<u16> {
    if token.len() == 1 {
        let b = token.as_bytes()[0];
        if b.is_ascii_alphabetic() {
            return Some(b.to_ascii_uppercase() as u16);
        }
        if b.is_ascii_digit() {
            return Some(b as u16);
        }
        if b == b'`' || b == b'~' {
            return Some(VK_OEM_3.0);
        }
    }

    if let Some(rest) = token.strip_prefix('F').or_else(|| token.strip_prefix('f')) {
        if let Ok(num) = rest.parse::<u16>() {
            if (1..=24).contains(&num) {
                return Some(0x70 + (num - 1));
            }
        }
    }

    if let Some(hex) = token
        .strip_prefix("VK_0x")
        .or_else(|| token.strip_prefix("vk_0x"))
    {
        if let Ok(code) = u16::from_str_radix(hex, 16) {
            if code > 0 {
                return Some(code);
            }
        }
    }

    match token.to_ascii_lowercase().as_str() {
        "backquote" | "tilde" | "grave" => Some(VK_OEM_3.0),
        "space" => Some(VK_SPACE.0),
        "tab" => Some(VK_TAB.0),
        "enter" | "return" => Some(VK_RETURN.0),
        "esc" | "escape" => Some(VK_ESCAPE.0),
        "backspace" | "back" => Some(VK_BACK.0),
        "insert" | "ins" => Some(VK_INSERT.0),
        "delete" | "del" => Some(VK_DELETE.0),
        "home" => Some(VK_HOME.0),
        "end" => Some(VK_END.0),
        "pageup" | "pgup" => Some(VK_PRIOR.0),
        "pagedown" | "pgdn" => Some(VK_NEXT.0),
        "left" => Some(VK_LEFT.0),
        "right" => Some(VK_RIGHT.0),
        "up" => Some(VK_UP.0),
        "down" => Some(VK_DOWN.0),
        "minus" => Some(VK_OEM_MINUS.0),
        "plus" | "equals" => Some(VK_OEM_PLUS.0),
        "comma" => Some(VK_OEM_COMMA.0),
        "period" => Some(VK_OEM_PERIOD.0),
        "semicolon" => Some(VK_OEM_1.0),
        "slash" => Some(VK_OEM_2.0),
        "bracketleft" => Some(VK_OEM_4.0),
        "backslash" => Some(VK_OEM_5.0),
        "bracketright" => Some(VK_OEM_6.0),
        "printscreen" | "prtsc" | "prtscr" | "snapshot" | "print" => Some(VK_SNAPSHOT.0),
        "quote" => Some(VK_OEM_7.0),
        _ => None,
    }
}

fn format_vk_token(vk: u16) -> String {
    if (b'A' as u16..=b'Z' as u16).contains(&vk) || (b'0' as u16..=b'9' as u16).contains(&vk) {
        return char::from(vk as u8).to_string();
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", (vk - 0x70) + 1);
    }
    match vk {
        x if x == VK_OEM_3.0 => "Backquote".into(),
        x if x == VK_SPACE.0 => "Space".into(),
        x if x == VK_TAB.0 => "Tab".into(),
        x if x == VK_RETURN.0 => "Enter".into(),
        x if x == VK_ESCAPE.0 => "Escape".into(),
        x if x == VK_BACK.0 => "Backspace".into(),
        x if x == VK_INSERT.0 => "Insert".into(),
        x if x == VK_DELETE.0 => "Delete".into(),
        x if x == VK_HOME.0 => "Home".into(),
        x if x == VK_END.0 => "End".into(),
        x if x == VK_PRIOR.0 => "PageUp".into(),
        x if x == VK_NEXT.0 => "PageDown".into(),
        x if x == VK_LEFT.0 => "Left".into(),
        x if x == VK_RIGHT.0 => "Right".into(),
        x if x == VK_UP.0 => "Up".into(),
        x if x == VK_DOWN.0 => "Down".into(),
        x if x == VK_OEM_MINUS.0 => "Minus".into(),
        x if x == VK_OEM_PLUS.0 => "Plus".into(),
        x if x == VK_OEM_COMMA.0 => "Comma".into(),
        x if x == VK_OEM_PERIOD.0 => "Period".into(),
        x if x == VK_OEM_1.0 => "Semicolon".into(),
        x if x == VK_OEM_2.0 => "Slash".into(),
        x if x == VK_OEM_4.0 => "BracketLeft".into(),
        x if x == VK_OEM_5.0 => "Backslash".into(),
        x if x == VK_OEM_6.0 => "BracketRight".into(),
        x if x == VK_SNAPSHOT.0 => "PrintScreen".into(),
        x if x == VK_OEM_7.0 => "Quote".into(),
        other => format!("VK_0x{:02X}", other),
    }
}

fn format_vk_display(vk: u16) -> String {
    match vk {
        x if x == VK_OEM_3.0 => "`".into(),
        x if x == VK_OEM_MINUS.0 => "-".into(),
        x if x == VK_OEM_PLUS.0 => "=".into(),
        x if x == VK_OEM_COMMA.0 => ",".into(),
        x if x == VK_OEM_PERIOD.0 => ".".into(),
        x if x == VK_OEM_1.0 => ";".into(),
        x if x == VK_OEM_2.0 => "/".into(),
        x if x == VK_OEM_4.0 => "[".into(),
        x if x == VK_OEM_5.0 => "\\".into(),
        x if x == VK_OEM_6.0 => "]".into(),
        x if x == VK_OEM_7.0 => "'".into(),
        _ => format_vk_token(vk),
    }
}

pub fn execute_command(
    cmd: CommandAction,
    state: &mut WindowStateTracker,
    free_cursor_active: &Arc<AtomicBool>,
    free_cursor_module_enabled: bool,
    guard: Option<&mut CursorGuard>,
) {
    // SAFETY: Queries the currently focused foreground window handle.
    let fg_hwnd = unsafe { GetForegroundWindow() };

    match cmd {
        CommandAction::MoveToNextMonitor => {
            let _ = move_window_to_adjacent_monitor(fg_hwnd, 1);
        }
        CommandAction::MoveToPrevMonitor => {
            let _ = move_window_to_adjacent_monitor(fg_hwnd, -1);
        }
        CommandAction::SwapMonitorWindows => {
            swap_top_windows_across_monitors(fg_hwnd);
        }
        CommandAction::ToggleAlwaysOnTop => {
            let _ = toggle_always_on_top(fg_hwnd);
        }
        CommandAction::ToggleBorderlessFullscreen => {
            let _ = state.toggle_borderless(fg_hwnd);
        }
        CommandAction::ToggleFreeCursor => {
            if !free_cursor_module_enabled {
                free_cursor_active.store(false, Ordering::SeqCst);
                return;
            }
            let now_active = !free_cursor_active.fetch_xor(true, Ordering::SeqCst);
            if now_active {
                if let Some(g) = guard {
                    g.activate_focus_shield();
                }
            }
        }
        CommandAction::MinimizeToTray => {
            state.hide_window_to_tray(fg_hwnd);
        }
        CommandAction::CenterWindow => {
            let _ = center_window_on_current_monitor(fg_hwnd);
        }
        CommandAction::ToggleCompactBorderless => {
            let _ = state.toggle_compact_borderless(fg_hwnd);
        }
        CommandAction::LowerWindow => {
            let _ = lower_window(fg_hwnd);
        }
        CommandAction::MinimizeOtherWindows => {
            minimize_other_windows(fg_hwnd);
        }
        CommandAction::ToggleRollWindow => {
            let _ = state.toggle_roll_window(fg_hwnd);
        }
        CommandAction::TileLeftHalf => {
            let _ = state.tile_window(fg_hwnd, GridSlot::LeftHalf);
        }
        CommandAction::TileRightHalf => {
            let _ = state.tile_window(fg_hwnd, GridSlot::RightHalf);
        }
        CommandAction::TileTopHalf => {
            let _ = state.tile_window(fg_hwnd, GridSlot::TopHalf);
        }
        CommandAction::TileBottomHalf => {
            let _ = state.tile_window(fg_hwnd, GridSlot::BottomHalf);
        }
        CommandAction::TileTopLeftQuarter => {
            let _ = state.tile_window(fg_hwnd, GridSlot::TopLeftQuarter);
        }
        CommandAction::TileTopRightQuarter => {
            let _ = state.tile_window(fg_hwnd, GridSlot::TopRightQuarter);
        }
        CommandAction::TileBottomLeftQuarter => {
            let _ = state.tile_window(fg_hwnd, GridSlot::BottomLeftQuarter);
        }
        CommandAction::TileBottomRightQuarter => {
            let _ = state.tile_window(fg_hwnd, GridSlot::BottomRightQuarter);
        }
        CommandAction::TileLeftThird => {
            let _ = state.tile_window(fg_hwnd, GridSlot::LeftThird);
        }
        CommandAction::TileCenterThird => {
            let _ = state.tile_window(fg_hwnd, GridSlot::CenterThird);
        }
        CommandAction::TileRightThird => {
            let _ = state.tile_window(fg_hwnd, GridSlot::RightThird);
        }
        CommandAction::TileLeftTwoThirds => {
            let _ = state.tile_window(fg_hwnd, GridSlot::LeftTwoThirds);
        }
        CommandAction::TileRightTwoThirds => {
            let _ = state.tile_window(fg_hwnd, GridSlot::RightTwoThirds);
        }
        CommandAction::TileCyclePreset => {
            let _ = state.cycle_window_grid(fg_hwnd);
        }
        CommandAction::CaptureScreen
        | CommandAction::CaptureActiveWindow
        | CommandAction::CaptureRegion
        | CommandAction::CapturePin
        | CommandAction::CaptureOcr
        | CommandAction::CaptureQr
        | CommandAction::CaptureScrolling
        | CommandAction::TogglePinClickThrough
        | CommandAction::OpenScreenshotHistory
        | CommandAction::ToggleLauncher
        | CommandAction::OpenImageEditor
        | CommandAction::OpenWindowActionMenu
        | CommandAction::KillActiveProcess
        | CommandAction::KillProcessByClick => {}
    }
}

fn find_swap_candidate_on_monitor(mon: &MonitorDescriptor) -> Option<HWND> {
    let center = POINT {
        x: (mon.rc_work.left + mon.rc_work.right) / 2,
        y: (mon.rc_work.top + mon.rc_work.bottom) / 2,
    };

    // SAFETY: Queries window at monitor center and verifies GA_ROOT belongs to `mon`.
    let center_candidate = unsafe {
        let raw = WindowFromPoint(center);
        if raw.0.is_null() {
            None
        } else {
            let root = GetAncestor(raw, GA_ROOT);
            let target = if root.0.is_null() { raw } else { root };
            if is_valid_target_window(target)
                && get_monitor_for_window(target).map(|m| m.handle) == Some(mon.handle)
            {
                Some(target)
            } else {
                None
            }
        }
    };

    center_candidate.or_else(|| find_topmost_window_on_monitor(mon.handle))
}

fn swap_top_windows_across_monitors(fg_hwnd: HWND) {
    let monitors = enumerate_monitors_fast();
    if monitors.len() < 2 {
        return;
    }

    let idx_a = if is_valid_target_window(fg_hwnd) {
        get_monitor_for_window(fg_hwnd)
            .and_then(|fg_mon| monitors.iter().position(|m| m.handle == fg_mon.handle))
            .unwrap_or(0)
    } else {
        0
    };
    let idx_b = (idx_a + 1) % monitors.len();

    let mon_a = &monitors[idx_a];
    let mon_b = &monitors[idx_b];

    let hwnd_a = find_swap_candidate_on_monitor(mon_a);
    let hwnd_b = find_swap_candidate_on_monitor(mon_b);

    if let Some(a) = hwnd_a {
        let _ = move_window_between_monitors(a, mon_a, mon_b);
    }
    if let Some(b) = hwnd_b {
        if Some(b) != hwnd_a {
            let _ = move_window_between_monitors(b, mon_b, mon_a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn hotkey_binding_parse_canonical_and_bare_key_policy() {
        // Bare typing keys must be rejected as global hotkeys.
        assert_eq!(HotkeyBinding::parse("A"), None);
        assert_eq!(HotkeyBinding::parse("Space"), None);
        assert_eq!(HotkeyBinding::parse("Enter"), None);
        assert_eq!(HotkeyBinding::parse(""), None);
        assert_eq!(HotkeyBinding::parse("Ctrl+"), None);

        // Bare function keys and PrintScreen are allowed globally.
        let f12 = HotkeyBinding::parse("f12").expect("F12 must parse");
        assert_eq!(f12.modifiers, 0);
        assert_eq!(f12.format_canonical(), "F12");

        let prtsc = HotkeyBinding::parse("prtsc").expect("PrintScreen must parse");
        assert_eq!(prtsc.modifiers, 0);
        assert_eq!(prtsc.format_canonical(), "PrintScreen");

        // Canonical modifier order is Win+Ctrl+Alt+Shift.
        let combo = HotkeyBinding::parse("shift + super + alt + ctrl + `")
            .expect("combo with backquote must parse");
        assert_eq!(combo.modifiers, MOD_WIN | MOD_CTRL | MOD_ALT | MOD_SHIFT);
        assert_eq!(combo.format_canonical(), "Win+Ctrl+Alt+Shift+Backquote");
        assert_eq!(combo.format_display(), "Win+Ctrl+Alt+Shift+`");
        assert_eq!(
            HotkeyBinding::parse(&combo.format_canonical()),
            Some(combo)
        );
    }

    #[test]
    fn titlebar_trigger_parse_pack_roundtrip_and_lmb_guard() {
        // Bare LeftClick must be rejected so normal window dragging/clicking isn't hijacked.
        assert_eq!(TitlebarTrigger::parse("LeftClick"), None);
        assert_eq!(TitlebarTrigger::parse("lmb"), None);

        let alt_lmb = TitlebarTrigger::parse("alt+lmb").expect("Alt+LeftClick allowed");
        assert_eq!(alt_lmb.format_canonical(), "Alt+LeftClick");

        let samples = [
            "MiddleClick",
            "Ctrl+RightClick",
            "Alt+LeftClick",
            "Shift+MouseX1",
            "Win+MouseX2",
            "WheelUp",
            "Ctrl+Alt+WheelDown",
            "Alt+F2",
        ];
        for spec in samples {
            let parsed = TitlebarTrigger::parse(spec).expect("valid trigger");
            let packed = parsed.pack();
            let unpacked = TitlebarTrigger::unpack(packed).expect("unpack succeeds");
            assert_eq!(unpacked, parsed);
            assert_eq!(
                TitlebarTrigger::parse(&parsed.format_canonical()),
                Some(parsed)
            );
        }
        assert_eq!(TitlebarTrigger::unpack(0), None);
    }

    #[test]
    fn hotkey_conflict_resolution_and_sanitize() {
        let mut cfg = AppConfig::default();
        let prev_binding = cfg
            .hotkey_for_action(CommandAction::MoveToPrevMonitor)
            .expect("default MoveToPrevMonitor binding");

        // Assigning MoveToPrevMonitor's combo to MoveToNextMonitor must displace MoveToPrevMonitor.
        let displaced = cfg.set_hotkey_for_action(CommandAction::MoveToNextMonitor, prev_binding);
        assert_eq!(displaced, Some(CommandAction::MoveToPrevMonitor));
        assert_eq!(cfg.hotkey_for_action(CommandAction::MoveToPrevMonitor), None);
        assert_eq!(
            cfg.hotkey_for_action(CommandAction::MoveToNextMonitor),
            Some(prev_binding)
        );

        // Sanitize deduplicates conflicting actions/combos and rejects bare keys.
        cfg.hotkeys.clear();
        cfg.hotkeys
            .insert("A".into(), CommandAction::CenterWindow);
        cfg.hotkeys
            .insert("control+shift+c".into(), CommandAction::CenterWindow);
        cfg.hotkeys
            .insert("Ctrl+Shift+C".into(), CommandAction::LowerWindow);
        cfg.sanitize();
        assert_eq!(cfg.hotkeys.len(), 1);
        assert!(cfg.hotkeys.contains_key("Ctrl+Shift+C"));
    }

    #[test]
    fn chord_key_parsing_allows_bare_keys_and_rejects_escape() {
        assert_eq!(HotkeyBinding::parse_chord_key("Escape"), None);
        assert_eq!(HotkeyBinding::parse_chord_key("esc"), None);
        assert_eq!(HotkeyBinding::parse_chord_key(""), None);
        assert_eq!(HotkeyBinding::parse_chord_key("Ctrl+Foo+T"), None);
        assert_eq!(HotkeyBinding::parse_chord_key("Ctrl+A+B"), None);
        assert_eq!(HotkeyBinding::parse("Ctrl+Foo+A"), None);
        assert_eq!(HotkeyBinding::parse("Ctrl+A+B"), None);

        let bare_t = HotkeyBinding::parse_chord_key("t").expect("bare T must parse as chord key");
        assert_eq!(bare_t.modifiers, 0);
        assert_eq!(bare_t.format_canonical(), "T");
        assert_eq!(bare_t.format_display(), "T");

        let shift_l = HotkeyBinding::parse_chord_key("shift+l").expect("Shift+L chord key");
        assert_eq!(shift_l.modifiers, MOD_SHIFT);
        assert_eq!(shift_l.format_canonical(), "Shift+L");
    }
}

