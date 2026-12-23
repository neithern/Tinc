//! 自定义快捷键核心模型、零分配查表与冲突/危险组合校验。
//!
//! 本模块是 Tinc 全部可定制快捷键的单一数据源（Single Source of Truth）：
//! - `KeyChord` 为 4 字节紧凑值类型（`Copy + Eq + Ord + Hash`）；
//! - `ShortcutMap` 通过 `Arc<ShortcutMap>` 挂载在 `TincApp`（仅占 8 字节内联空间），
//!   热路径采用排序数组二分查找，零堆分配完成路由与展示标签读取；
//! - 持久化采用稀疏 diff 映射存入 `config.json` 的 `"tinc"."shortcuts"`（仅记录相对默认值的变更，显式禁绑记为 `""`）。

use std::collections::BTreeMap;

use winc_config::OptionAsMeta;
use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::app::settings::{QuickTerminalHotkey, TincPrefs};
use crate::i18n::tr;
use crate::menu::MenuCommand;

/// `AppKit` `NSEventModifierFlags` 位掩码常量（用于 `NSMenuItem.keyEquivalentModifierMask`）。
pub(crate) const APPKIT_MOD_SHIFT: usize = 1 << 17;
pub(crate) const APPKIT_MOD_CONTROL: usize = 1 << 18;
pub(crate) const APPKIT_MOD_OPTION: usize = 1 << 19;
pub(crate) const APPKIT_MOD_COMMAND: usize = 1 << 20;

/// Carbon `RegisterEventHotKey` 修饰键位掩码常量（与 `AppKit` 掩码不同，严禁混用）。
pub(crate) const CARBON_CMD_KEY: u32 = 1 << 8;
pub(crate) const CARBON_SHIFT_KEY: u32 = 1 << 9;
pub(crate) const CARBON_OPTION_KEY: u32 = 1 << 11;
pub(crate) const CARBON_CONTROL_KEY: u32 = 1 << 12;

/// 4-bit 规范化修饰键掩码（`CTRL` / `ALT` / `SHIFT` / `SUPER`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub(crate) struct ModMask(u8);

impl ModMask {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const CTRL: Self = Self(1 << 0);
    pub(crate) const ALT: Self = Self(1 << 1);
    pub(crate) const SHIFT: Self = Self(1 << 2);
    pub(crate) const SUPER: Self = Self(1 << 3);

    /// 返回按位合并后的修饰键掩码。
    #[inline]
    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// 返回去掉指定修饰键位后的掩码。
    #[inline]
    pub(crate) const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// 是否包含指定修饰键位。
    #[inline]
    pub(crate) const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// 是否无任何修饰键。
    #[inline]
    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub(crate) const fn ctrl(self) -> bool {
        self.contains(Self::CTRL)
    }

    #[inline]
    pub(crate) const fn alt(self) -> bool {
        self.contains(Self::ALT)
    }

    #[inline]
    pub(crate) const fn shift(self) -> bool {
        self.contains(Self::SHIFT)
    }

    #[inline]
    pub(crate) const fn super_key(self) -> bool {
        self.contains(Self::SUPER)
    }

    /// 从 `winit` 的 `ModifiersState` 提取 4-bit 规范化修饰键。
    #[inline]
    pub(crate) fn from_winit(m: ModifiersState) -> Self {
        let mut bits = 0u8;
        if m.control_key() {
            bits |= Self::CTRL.0;
        }
        if m.alt_key() {
            bits |= Self::ALT.0;
        }
        if m.shift_key() {
            bits |= Self::SHIFT.0;
        }
        if m.super_key() {
            bits |= Self::SUPER.0;
        }
        Self(bits)
    }
}

/// 规范化主键（2 字节紧凑枚举，跨键盘布局稳定）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum KeySpec {
    /// 基准小写 ASCII 字符：`a-z`、`0-9`、`,`、`.`、`/`、`;`、`'`、`[`、`]`、`\`、`-`、`=`、`` ` ``。
    Char(u8),
    Enter,
    Tab,
    Space,
    Backspace,
    Delete,
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    /// 功能键 `F1..=F20`。
    F(u8),
}

const _: () = assert!(std::mem::size_of::<KeySpec>() == 2);

impl KeySpec {
    /// 判断是否为允许作为 `KeySpec::Char` 的基准 ASCII 字符。
    #[inline]
    pub(crate) const fn is_valid_base_char(ch: char) -> bool {
        matches!(
            ch,
            'a'..='z'
                | '0'..='9'
                | ','
                | '.'
                | '/'
                | ';'
                | '\''
                | '['
                | ']'
                | '\\'
                | '-'
                | '='
                | '`'
        )
    }

    /// 归一化 Shift 符号为对应美式物理基准键（如 `+` -> `=`、`{` -> `[`、`A` -> `a`）。
    #[inline]
    pub(crate) const fn normalize_base_char(ch: char) -> Option<u8> {
        let base = match ch {
            'A'..='Z' => (ch as u8) + (b'a' - b'A'),
            '!' => b'1',
            '@' => b'2',
            '#' => b'3',
            '$' => b'4',
            '%' => b'5',
            '^' => b'6',
            '&' => b'7',
            '*' => b'8',
            '(' => b'9',
            ')' => b'0',
            '_' => b'-',
            '+' => b'=',
            '{' => b'[',
            '}' => b']',
            '|' => b'\\',
            ':' => b';',
            '"' => b'\'',
            '<' => b',',
            '>' => b'.',
            '?' => b'/',
            '~' => b'`',
            c if Self::is_valid_base_char(c) => c as u8,
            _ => return None,
        };
        Some(base)
    }

    /// 解析规范主键名称（兼容常见别名，大小写不敏感）。
    pub(crate) fn parse(token: &str) -> Option<Self> {
        let t = token.trim();
        if t.is_empty() {
            return None;
        }
        if t.chars().count() == 1 {
            let ch = t.chars().next()?;
            return Self::normalize_base_char(ch).map(Self::Char);
        }
        let lower = t.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix('f')
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = rest.parse::<u8>()
            && (1..=20).contains(&n)
        {
            return Some(Self::F(n));
        }
        Some(match lower.as_str() {
            "enter" | "return" | "ret" | "cr" => Self::Enter,
            "tab" => Self::Tab,
            "space" | "spacebar" => Self::Space,
            "backspace" | "bs" => Self::Backspace,
            "delete" | "del" => Self::Delete,
            "escape" | "esc" => Self::Escape,
            "arrowup" | "up" => Self::ArrowUp,
            "arrowdown" | "down" => Self::ArrowDown,
            "arrowleft" | "left" => Self::ArrowLeft,
            "arrowright" | "right" => Self::ArrowRight,
            "home" => Self::Home,
            "end" => Self::End,
            "pageup" | "pgup" => Self::PageUp,
            "pagedown" | "pgdn" | "pgdown" => Self::PageDown,
            "grave" | "backquote" | "backtick" => Self::Char(b'`'),
            "minus" | "dash" => Self::Char(b'-'),
            "equal" | "equals" | "plus" => Self::Char(b'='),
            "comma" => Self::Char(b','),
            "period" | "dot" => Self::Char(b'.'),
            "slash" => Self::Char(b'/'),
            "backslash" => Self::Char(b'\\'),
            "semicolon" => Self::Char(b';'),
            "quote" | "apostrophe" => Self::Char(b'\''),
            "bracketleft" | "lbracket" => Self::Char(b'['),
            "bracketright" | "rbracket" => Self::Char(b']'),
            _ => return None,
        })
    }

    /// 序列化为持久化规范名（写入 `config.json` 的 `"tinc"."shortcuts"`）。
    pub(crate) fn write_canonical(self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Self::Char(b) => {
                let ch = (b as char).to_ascii_uppercase();
                out.push(ch);
            }
            Self::Enter => out.push_str("Enter"),
            Self::Tab => out.push_str("Tab"),
            Self::Space => out.push_str("Space"),
            Self::Backspace => out.push_str("Backspace"),
            Self::Delete => out.push_str("Delete"),
            Self::Escape => out.push_str("Escape"),
            Self::ArrowUp => out.push_str("ArrowUp"),
            Self::ArrowDown => out.push_str("ArrowDown"),
            Self::ArrowLeft => out.push_str("ArrowLeft"),
            Self::ArrowRight => out.push_str("ArrowRight"),
            Self::Home => out.push_str("Home"),
            Self::End => out.push_str("End"),
            Self::PageUp => out.push_str("PageUp"),
            Self::PageDown => out.push_str("PageDown"),
            Self::F(n) => {
                let _ = write!(out, "F{n}");
            }
        }
    }

    /// 返回供界面按键帽渲染的展示字符（macOS 使用原生符号）。
    pub(crate) fn display_cap(self, is_macos: bool) -> &'static str {
        match self {
            Self::Char(b) => match b {
                b'a' => "A",
                b'b' => "B",
                b'c' => "C",
                b'd' => "D",
                b'e' => "E",
                b'f' => "F",
                b'g' => "G",
                b'h' => "H",
                b'i' => "I",
                b'j' => "J",
                b'k' => "K",
                b'l' => "L",
                b'm' => "M",
                b'n' => "N",
                b'o' => "O",
                b'p' => "P",
                b'q' => "Q",
                b'r' => "R",
                b's' => "S",
                b't' => "T",
                b'u' => "U",
                b'v' => "V",
                b'w' => "W",
                b'x' => "X",
                b'y' => "Y",
                b'z' => "Z",
                b'0' => "0",
                b'1' => "1",
                b'2' => "2",
                b'3' => "3",
                b'4' => "4",
                b'5' => "5",
                b'6' => "6",
                b'7' => "7",
                b'8' => "8",
                b'9' => "9",
                b',' => ",",
                b'.' => ".",
                b'/' => "/",
                b';' => ";",
                b'\'' => "'",
                b'[' => "[",
                b']' => "]",
                b'\\' => "\\",
                b'-' => "-",
                b'=' => "=",
                b'`' => "`",
                _ => "?",
            },
            Self::Enter => {
                if is_macos {
                    "↩"
                } else {
                    "Enter"
                }
            }
            Self::Tab => {
                if is_macos {
                    "⇥"
                } else {
                    "Tab"
                }
            }
            Self::Space => "Space",
            Self::Backspace => {
                if is_macos {
                    "⌫"
                } else {
                    "Backspace"
                }
            }
            Self::Delete => {
                if is_macos {
                    "⌦"
                } else {
                    "Del"
                }
            }
            Self::Escape => {
                if is_macos {
                    "⎋"
                } else {
                    "Esc"
                }
            }
            Self::ArrowUp => "↑",
            Self::ArrowDown => "↓",
            Self::ArrowLeft => "←",
            Self::ArrowRight => "→",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PgUp",
            Self::PageDown => "PgDn",
            Self::F(n) => match n {
                1 => "F1",
                2 => "F2",
                3 => "F3",
                4 => "F4",
                5 => "F5",
                6 => "F6",
                7 => "F7",
                8 => "F8",
                9 => "F9",
                10 => "F10",
                11 => "F11",
                12 => "F12",
                13 => "F13",
                14 => "F14",
                15 => "F15",
                16 => "F16",
                17 => "F17",
                18 => "F18",
                19 => "F19",
                20 => "F20",
                _ => "F?",
            },
        }
    }

    /// 返回供 macOS `NSMenuItem.keyEquivalent` 使用的字符或 `NSEvent` 功能键码。
    pub(crate) const fn macos_menu_key(self) -> &'static str {
        match self {
            Self::Char(b) => match b {
                b'a' => "a",
                b'b' => "b",
                b'c' => "c",
                b'd' => "d",
                b'e' => "e",
                b'f' => "f",
                b'g' => "g",
                b'h' => "h",
                b'i' => "i",
                b'j' => "j",
                b'k' => "k",
                b'l' => "l",
                b'm' => "m",
                b'n' => "n",
                b'o' => "o",
                b'p' => "p",
                b'q' => "q",
                b'r' => "r",
                b's' => "s",
                b't' => "t",
                b'u' => "u",
                b'v' => "v",
                b'w' => "w",
                b'x' => "x",
                b'y' => "y",
                b'z' => "z",
                b'0' => "0",
                b'1' => "1",
                b'2' => "2",
                b'3' => "3",
                b'4' => "4",
                b'5' => "5",
                b'6' => "6",
                b'7' => "7",
                b'8' => "8",
                b'9' => "9",
                b',' => ",",
                b'.' => ".",
                b'/' => "/",
                b';' => ";",
                b'\'' => "'",
                b'[' => "[",
                b']' => "]",
                b'\\' => "\\",
                b'-' => "-",
                b'=' => "=",
                b'`' => "`",
                _ => "",
            },
            Self::Enter => "\r",
            Self::Tab => "\t",
            Self::Space => " ",
            Self::Backspace => "\u{0008}",
            Self::Delete => "\u{F728}",
            Self::Escape => "\u{001B}",
            Self::ArrowUp => "\u{F700}",
            Self::ArrowDown => "\u{F701}",
            Self::ArrowLeft => "\u{F702}",
            Self::ArrowRight => "\u{F703}",
            Self::Home => "\u{F729}",
            Self::End => "\u{F72B}",
            Self::PageUp => "\u{F72C}",
            Self::PageDown => "\u{F72D}",
            Self::F(n) => match n {
                1 => "\u{F704}",
                2 => "\u{F705}",
                3 => "\u{F706}",
                4 => "\u{F707}",
                5 => "\u{F708}",
                6 => "\u{F709}",
                7 => "\u{F70A}",
                8 => "\u{F70B}",
                9 => "\u{F70C}",
                10 => "\u{F70D}",
                11 => "\u{F70E}",
                12 => "\u{F70F}",
                13 => "\u{F710}",
                14 => "\u{F711}",
                15 => "\u{F712}",
                16 => "\u{F713}",
                17 => "\u{F714}",
                18 => "\u{F715}",
                19 => "\u{F716}",
                20 => "\u{F717}",
                _ => "",
            },
        }
    }

    /// 将主键映射为 macOS `<Carbon/HIToolbox/Events.h>` 硬件虚拟键码（`kVK_*`）。
    pub(crate) const fn carbon_key_code(self) -> Option<u32> {
        Some(match self {
            Self::Char(b) => match b {
                b'a' => 0x00,
                b's' => 0x01,
                b'd' => 0x02,
                b'f' => 0x03,
                b'h' => 0x04,
                b'g' => 0x05,
                b'z' => 0x06,
                b'x' => 0x07,
                b'c' => 0x08,
                b'v' => 0x09,
                b'b' => 0x0B,
                b'q' => 0x0C,
                b'w' => 0x0D,
                b'e' => 0x0E,
                b'r' => 0x0F,
                b'y' => 0x10,
                b't' => 0x11,
                b'1' => 0x12,
                b'2' => 0x13,
                b'3' => 0x14,
                b'4' => 0x15,
                b'6' => 0x16,
                b'5' => 0x17,
                b'=' => 0x18,
                b'9' => 0x19,
                b'7' => 0x1A,
                b'-' => 0x1B,
                b'8' => 0x1C,
                b'0' => 0x1D,
                b']' => 0x1E,
                b'o' => 0x1F,
                b'u' => 0x20,
                b'[' => 0x21,
                b'i' => 0x22,
                b'p' => 0x23,
                b'l' => 0x25,
                b'j' => 0x26,
                b'\'' => 0x27,
                b'k' => 0x28,
                b';' => 0x29,
                b'\\' => 0x2A,
                b',' => 0x2B,
                b'/' => 0x2C,
                b'n' => 0x2D,
                b'm' => 0x2E,
                b'.' => 0x2F,
                b'`' => 0x32,
                _ => return None,
            },
            Self::Enter => 0x24,
            Self::Tab => 0x30,
            Self::Space => 0x31,
            Self::Backspace => 0x33,
            Self::Escape => 0x35,
            Self::Home => 0x73,
            Self::PageUp => 0x74,
            Self::Delete => 0x75,
            Self::End => 0x77,
            Self::PageDown => 0x79,
            Self::ArrowLeft => 0x7B,
            Self::ArrowRight => 0x7C,
            Self::ArrowDown => 0x7D,
            Self::ArrowUp => 0x7E,
            Self::F(n) => match n {
                1 => 0x7A,
                2 => 0x78,
                3 => 0x63,
                4 => 0x76,
                5 => 0x60,
                6 => 0x61,
                7 => 0x62,
                8 => 0x64,
                9 => 0x65,
                10 => 0x6D,
                11 => 0x67,
                12 => 0x6F,
                13 => 0x69,
                14 => 0x6B,
                15 => 0x71,
                16 => 0x6A,
                17 => 0x40,
                18 => 0x4F,
                19 => 0x50,
                20 => 0x5A,
                _ => return None,
            },
        })
    }
}

/// 紧凑组合键（严格 4 字节，`Copy + Eq + Hash + Ord`）。
#[repr(C, align(4))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct KeyChord {
    pub mods: ModMask,
    pub key: KeySpec,
}

const _: () = assert!(std::mem::size_of::<KeyChord>() == 4);

impl KeyChord {
    #[inline]
    pub(crate) const fn new(mods: ModMask, key: KeySpec) -> Self {
        Self { mods, key }
    }

    /// 解析规范快捷键字符串（如 `"Cmd+Shift+D"`、`"Ctrl+Grave"`）；空串返回 `None`。
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        // 处理尾部为 `+` 的写法（如 `"Cmd++"` -> mods=`Cmd`, key=`+` 归一化为 `=`）
        let (prefix, key_tok) = if let Some(before) = trimmed.strip_suffix("++") {
            (before, "+")
        } else if trimmed == "+" {
            ("", "+")
        } else {
            match trimmed.rsplit_once('+') {
                Some((left, right)) => (left, right),
                None => ("", trimmed),
            }
        };
        let key = KeySpec::parse(key_tok)?;
        let mut mods = ModMask::NONE;
        if !prefix.is_empty() {
            for part in prefix.split('+') {
                let p = part.trim();
                if p.is_empty() {
                    return None;
                }
                match p.to_ascii_lowercase().as_str() {
                    "cmd" | "command" | "super" | "meta" | "⌘" => {
                        mods = mods.union(ModMask::SUPER);
                    }
                    "ctrl" | "control" | "⌃" => {
                        mods = mods.union(ModMask::CTRL);
                    }
                    "alt" | "opt" | "option" | "⌥" => {
                        mods = mods.union(ModMask::ALT);
                    }
                    "shift" | "⇧" => {
                        mods = mods.union(ModMask::SHIFT);
                    }
                    _ => return None,
                }
            }
        }
        Some(Self { mods, key })
    }

    /// 序列化为持久化规范字符串（如 `"Ctrl+Shift+Cmd+D"` -> 按固定顺序 `Ctrl+Opt+Shift+Cmd+<Key>`）。
    pub(crate) fn to_canonical_string(self) -> String {
        let mut out = String::with_capacity(24);
        if self.mods.ctrl() {
            out.push_str("Ctrl+");
        }
        if self.mods.alt() {
            out.push_str("Opt+");
        }
        if self.mods.shift() {
            out.push_str("Shift+");
        }
        if self.mods.super_key() {
            out.push_str("Cmd+");
        }
        self.key.write_canonical(&mut out);
        out
    }

    /// 返回零堆分配按键帽切片（最多 5 枚：`⌃`、`⌥`、`⇧`、`⌘` + 主键）。
    pub(crate) fn keycaps(self, is_macos: bool) -> ([&'static str; 5], usize) {
        let mut caps = [""; 5];
        let mut len = 0usize;
        if self.mods.ctrl() {
            caps[len] = if is_macos { "⌃" } else { "Ctrl" };
            len += 1;
        }
        if self.mods.alt() {
            caps[len] = if is_macos { "⌥" } else { "Alt" };
            len += 1;
        }
        if self.mods.shift() {
            caps[len] = if is_macos { "⇧" } else { "Shift" };
            len += 1;
        }
        if self.mods.super_key() {
            caps[len] = if is_macos { "⌘" } else { "Super" };
            len += 1;
        }
        caps[len] = self.key.display_cap(is_macos);
        len += 1;
        (caps, len)
    }

    /// 格式化为面向用户的单串展示标签（macOS 如 `⇧⌘D`，非 macOS 如 `Ctrl+Shift+D`）。
    pub(crate) fn format_display(self, is_macos: bool) -> String {
        let (caps, len) = self.keycaps(is_macos);
        let mut out = String::with_capacity(16);
        for (i, &cap) in caps[..len].iter().enumerate() {
            if !is_macos && i > 0 {
                out.push('+');
            }
            out.push_str(cap);
        }
        out
    }

    /// 转换为 macOS `NSMenuItem` 所需的 `(keyEquivalent, modifierMask)`。
    ///
    /// **`AppKit` 关键约束**：仅当组合键包含 `⌘`（`SUPER`）或 `⌃`（`CTRL`）时才挂到顶部菜单项；
    /// 若为纯 `⌥+键`、纯 `⇧+键` 或无修饰功能键（如 `F2`），返回 `("", 0)` 解绑菜单项加速键，
    /// 交由 `winit` `on_key()` 路由，防止 `AppKit` 误拦或蜂鸣。
    pub(crate) const fn to_macos_menu_equivalent(self) -> (&'static str, usize) {
        if !self.mods.super_key() && !self.mods.ctrl() {
            return ("", 0);
        }
        let key = self.key.macos_menu_key();
        if key.is_empty() {
            return ("", 0);
        }
        let mut mask = 0usize;
        if self.mods.shift() {
            mask |= APPKIT_MOD_SHIFT;
        }
        if self.mods.ctrl() {
            mask |= APPKIT_MOD_CONTROL;
        }
        if self.mods.alt() {
            mask |= APPKIT_MOD_OPTION;
        }
        if self.mods.super_key() {
            mask |= APPKIT_MOD_COMMAND;
        }
        (key, mask)
    }

    /// 转换为 macOS Carbon `RegisterEventHotKey` 所需的 `(key_code, modifiers)`。
    ///
    /// 全局热键必须至少包含 `Ctrl`/`Opt`/`Cmd` 之一，或为功能键 `F1..=F20`；否则返回 `None`。
    pub(crate) const fn to_carbon_hotkey(self) -> Option<(u32, u32)> {
        let is_fn = matches!(self.key, KeySpec::F(_));
        if !is_fn && !self.mods.ctrl() && !self.mods.alt() && !self.mods.super_key() {
            return None;
        }
        let Some(code) = self.key.carbon_key_code() else {
            return None;
        };
        let mut mods = 0u32;
        if self.mods.super_key() {
            mods |= CARBON_CMD_KEY;
        }
        if self.mods.shift() {
            mods |= CARBON_SHIFT_KEY;
        }
        if self.mods.alt() {
            mods |= CARBON_OPTION_KEY;
        }
        if self.mods.ctrl() {
            mods |= CARBON_CONTROL_KEY;
        }
        Some((code, mods))
    }

    /// 从 `winit` 键盘事件提取规范化 `KeyChord`；纯修饰键或无法识别的按键返回 `None`。
    ///
    /// 复用基准 ASCII 字符与非拉丁/IME 物理键回退逻辑，保证 `Shift+=`（`+`）、`Shift+[`（`{`）、
    /// 非美式布局与输入法拦截（`NamedKey::Process`）下录制与触发 100% 一致。
    pub(crate) fn from_winit(event: &KeyEvent, m: ModifiersState) -> Option<Self> {
        let mods = ModMask::from_winit(m);
        let key = match &event.logical_key {
            Key::Named(named) => match named {
                NamedKey::Enter => KeySpec::Enter,
                NamedKey::Tab => KeySpec::Tab,
                NamedKey::Space => KeySpec::Space,
                NamedKey::Backspace => KeySpec::Backspace,
                NamedKey::Delete => KeySpec::Delete,
                NamedKey::Escape => KeySpec::Escape,
                NamedKey::ArrowUp => KeySpec::ArrowUp,
                NamedKey::ArrowDown => KeySpec::ArrowDown,
                NamedKey::ArrowLeft => KeySpec::ArrowLeft,
                NamedKey::ArrowRight => KeySpec::ArrowRight,
                NamedKey::Home => KeySpec::Home,
                NamedKey::End => KeySpec::End,
                NamedKey::PageUp => KeySpec::PageUp,
                NamedKey::PageDown => KeySpec::PageDown,
                NamedKey::F1 => KeySpec::F(1),
                NamedKey::F2 => KeySpec::F(2),
                NamedKey::F3 => KeySpec::F(3),
                NamedKey::F4 => KeySpec::F(4),
                NamedKey::F5 => KeySpec::F(5),
                NamedKey::F6 => KeySpec::F(6),
                NamedKey::F7 => KeySpec::F(7),
                NamedKey::F8 => KeySpec::F(8),
                NamedKey::F9 => KeySpec::F(9),
                NamedKey::F10 => KeySpec::F(10),
                NamedKey::F11 => KeySpec::F(11),
                NamedKey::F12 => KeySpec::F(12),
                NamedKey::F13 => KeySpec::F(13),
                NamedKey::F14 => KeySpec::F(14),
                NamedKey::F15 => KeySpec::F(15),
                NamedKey::F16 => KeySpec::F(16),
                NamedKey::F17 => KeySpec::F(17),
                NamedKey::F18 => KeySpec::F(18),
                NamedKey::F19 => KeySpec::F(19),
                NamedKey::F20 => KeySpec::F(20),
                NamedKey::Process => {
                    let ch = key_base_char(event, m)?;
                    KeySpec::Char(KeySpec::normalize_base_char(ch)?)
                }
                _ => return None,
            },
            _ => {
                let ch = key_base_char(event, m)?;
                KeySpec::Char(KeySpec::normalize_base_char(ch)?)
            }
        };
        Some(Self { mods, key })
    }
}

/// 提取快捷键/控制键的基准 ASCII 字符；非拉丁布局或输入法拦截（`NamedKey::Process`）时回退物理键位（对齐 Winc `c570efdf`）。
pub(crate) fn key_base_char(event: &KeyEvent, m: ModifiersState) -> Option<char> {
    if let Some(ch) = latin_char(&event.key_without_modifiers()) {
        return Some(ch);
    }
    let alt_gr = cfg!(windows) && m.control_key() && m.alt_key();
    if matches!(event.logical_key, Key::Named(NamedKey::Process)) {
        let ime_shortcut = m.control_key()
            || m.super_key()
            || (cfg!(not(target_os = "macos")) && m.alt_key() && !alt_gr);
        if !ime_shortcut {
            return None;
        }
        return us_char(&event.physical_key);
    }
    if (m.control_key() || m.alt_key() || m.super_key()) && !alt_gr {
        return us_char(&event.physical_key);
    }
    None
}

fn latin_char(key: &Key) -> Option<char> {
    let Key::Character(c) = key else {
        return None;
    };
    let ch = c.chars().next()?;
    (ch.is_ascii() && c.chars().count() == 1).then(|| ch.to_ascii_lowercase())
}

fn us_char(code: &PhysicalKey) -> Option<char> {
    let PhysicalKey::Code(code) = code else {
        return None;
    };
    Some(match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        KeyCode::Digit0 => '0',
        KeyCode::Minus => '-',
        KeyCode::Equal => '=',
        KeyCode::BracketLeft => '[',
        KeyCode::BracketRight => ']',
        KeyCode::Backslash => '\\',
        KeyCode::Semicolon => ';',
        KeyCode::Quote => '\'',
        KeyCode::Comma => ',',
        KeyCode::Period => '.',
        KeyCode::Slash => '/',
        KeyCode::Backquote => '`',
        _ => return None,
    })
}

/// 快捷键在设置页的逻辑分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutGroup {
    TabsAndPanes,
    FindAndNavigation,
    DisplayAndSettings,
    GlobalHotkey,
}

impl ShortcutGroup {
    pub(crate) const ALL: [Self; 4] = [
        Self::TabsAndPanes,
        Self::FindAndNavigation,
        Self::DisplayAndSettings,
        Self::GlobalHotkey,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::TabsAndPanes => tr("标签与窗格", "Tabs & Panes"),
            Self::FindAndNavigation => tr("查找与导航", "Find & Navigation"),
            Self::DisplayAndSettings => tr("显示与设置", "Display & Settings"),
            Self::GlobalHotkey => tr("全局快捷键", "Global Shortcut"),
        }
    }
}

/// 快捷键生效作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutScope {
    /// 系统级全局热键（macOS Carbon `RegisterEventHotKey`）。
    Global,
    /// 窗口级（主窗口与独立设置窗口均响应，如设置、缩放、关闭窗口）。
    Window,
    /// 仅终端焦点态响应（标签、分屏、查找、Agent、滚动、剪贴板）。
    Terminal,
}

/// 单个快捷键动作的声明式元数据。
#[allow(dead_code)] // 部分元信息字段保留供扩展与单测
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShortcutSpec {
    pub id: &'static str,
    pub group: ShortcutGroup,
    pub menu_cmd: Option<MenuCommand>,
    pub default_mac: Option<KeyChord>,
    pub default_other: Option<KeyChord>,
    pub scope: ShortcutScope,
    pub title: &'static str,
    pub keywords: &'static str,
}

/// Tinc 全部可定制快捷键动作（`#[repr(u8)]`，与 `ALL` 严格 1:1 对应）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ShortcutAction {
    // 窗口与设置
    OpenSettings = 0,
    NewWindow,
    CloseWindow,
    // 标签与窗格
    NewTab,
    ReopenClosedTab,
    ClosePane,
    SplitRight,
    SplitDown,
    ToggleZoomPane,
    EqualizeSplits,
    SwapPaneNext,
    DetachPane,
    PrevTab,
    NextTab,
    PrevPane,
    NextPane,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    ToggleBroadcastInput,
    ToggleLockPane,
    // Agent 与导航
    ToggleAgentPanel,
    SendToAgent,
    NextAttention,
    OpenInlineAgent,
    LinkHintMode,
    // 编辑、查找与回滚
    Copy,
    Paste,
    SelectAll,
    Clear,
    Find,
    GlobalFind,
    UseSelectionForFind,
    PrevBlock,
    NextBlock,
    FoldOutput,
    UnfoldOutput,
    ScrollPageUp,
    ScrollPageDown,
    ScrollHalfPageUp,
    ScrollHalfPageDown,
    ScrollToTop,
    ScrollToBottom,
    // 缩放
    ZoomIn,
    ZoomOut,
    ZoomReset,
    // 全局热键
    ToggleQuickTerminal,
}

impl ShortcutAction {
    pub(crate) const COUNT: usize = 52;

    pub(crate) const ALL: [Self; Self::COUNT] = [
        Self::OpenSettings,
        Self::NewWindow,
        Self::CloseWindow,
        Self::NewTab,
        Self::ReopenClosedTab,
        Self::ClosePane,
        Self::SplitRight,
        Self::SplitDown,
        Self::ToggleZoomPane,
        Self::EqualizeSplits,
        Self::SwapPaneNext,
        Self::DetachPane,
        Self::PrevTab,
        Self::NextTab,
        Self::PrevPane,
        Self::NextPane,
        Self::FocusPaneLeft,
        Self::FocusPaneRight,
        Self::FocusPaneUp,
        Self::FocusPaneDown,
        Self::ResizePaneLeft,
        Self::ResizePaneRight,
        Self::ResizePaneUp,
        Self::ResizePaneDown,
        Self::ToggleBroadcastInput,
        Self::ToggleLockPane,
        Self::ToggleAgentPanel,
        Self::SendToAgent,
        Self::NextAttention,
        Self::OpenInlineAgent,
        Self::LinkHintMode,
        Self::Copy,
        Self::Paste,
        Self::SelectAll,
        Self::Clear,
        Self::Find,
        Self::GlobalFind,
        Self::UseSelectionForFind,
        Self::PrevBlock,
        Self::NextBlock,
        Self::FoldOutput,
        Self::UnfoldOutput,
        Self::ScrollPageUp,
        Self::ScrollPageDown,
        Self::ScrollHalfPageUp,
        Self::ScrollHalfPageDown,
        Self::ScrollToTop,
        Self::ScrollToBottom,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::ToggleQuickTerminal,
    ];

    #[inline]
    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    /// 稳定持久化键名（永不随语言变化）。
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::OpenSettings => "app.openSettings",
            Self::NewWindow => "window.new",
            Self::CloseWindow => "window.close",
            Self::NewTab => "tab.new",
            Self::ReopenClosedTab => "tab.reopenClosed",
            Self::ClosePane => "pane.close",
            Self::SplitRight => "pane.splitRight",
            Self::SplitDown => "pane.splitDown",
            Self::ToggleZoomPane => "pane.toggleZoom",
            Self::EqualizeSplits => "pane.equalize",
            Self::SwapPaneNext => "pane.swapNext",
            Self::DetachPane => "pane.detach",
            Self::PrevTab => "tab.prev",
            Self::NextTab => "tab.next",
            Self::PrevPane => "pane.prev",
            Self::NextPane => "pane.next",
            Self::FocusPaneLeft => "pane.focusLeft",
            Self::FocusPaneRight => "pane.focusRight",
            Self::FocusPaneUp => "pane.focusUp",
            Self::FocusPaneDown => "pane.focusDown",
            Self::ResizePaneLeft => "pane.resizeLeft",
            Self::ResizePaneRight => "pane.resizeRight",
            Self::ResizePaneUp => "pane.resizeUp",
            Self::ResizePaneDown => "pane.resizeDown",
            Self::ToggleBroadcastInput => "pane.toggleBroadcast",
            Self::ToggleLockPane => "pane.toggleLock",
            Self::ToggleAgentPanel => "agent.togglePanel",
            Self::SendToAgent => "agent.send",
            Self::NextAttention => "agent.nextAttention",
            Self::OpenInlineAgent => "agent.inlinePrompt",
            Self::LinkHintMode => "terminal.linkHints",
            Self::Copy => "edit.copy",
            Self::Paste => "edit.paste",
            Self::SelectAll => "edit.selectAll",
            Self::Clear => "terminal.clear",
            Self::Find => "find.open",
            Self::GlobalFind => "find.global",
            Self::UseSelectionForFind => "find.useSelection",
            Self::PrevBlock => "command.prev",
            Self::NextBlock => "command.next",
            Self::FoldOutput => "command.foldOutput",
            Self::UnfoldOutput => "command.unfoldOutput",
            Self::ScrollPageUp => "scroll.pageUp",
            Self::ScrollPageDown => "scroll.pageDown",
            Self::ScrollHalfPageUp => "scroll.halfPageUp",
            Self::ScrollHalfPageDown => "scroll.halfPageDown",
            Self::ScrollToTop => "scroll.top",
            Self::ScrollToBottom => "scroll.bottom",
            Self::ZoomIn => "view.zoomIn",
            Self::ZoomOut => "view.zoomOut",
            Self::ZoomReset => "view.zoomReset",
            Self::ToggleQuickTerminal => "quickTerminal.toggle",
        }
    }

    /// 通过持久化键名反查动作。
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    /// 动作作用域。
    pub(crate) const fn scope(self) -> ShortcutScope {
        match self {
            Self::ToggleQuickTerminal => ShortcutScope::Global,
            Self::OpenSettings
            | Self::CloseWindow
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ZoomReset => ShortcutScope::Window,
            _ => ShortcutScope::Terminal,
        }
    }

    /// 返回指定平台下的默认绑定。
    pub(crate) const fn default_chord_for(self, is_macos: bool) -> Option<KeyChord> {
        use KeySpec as K;
        const CMD_MAC: ModMask = ModMask::SUPER;
        const CMD_OTHER: ModMask = ModMask::CTRL.union(ModMask::SHIFT);
        let cmd = if is_macos { CMD_MAC } else { CMD_OTHER };
        let cmd_shift = cmd.union(ModMask::SHIFT);
        let cmd_alt = cmd.union(ModMask::ALT);
        let cmd_ctrl_alt = cmd_alt.union(ModMask::CTRL);
        let cmd_ctrl_shift = cmd_shift.union(ModMask::CTRL);

        match self {
            Self::OpenSettings => Some(KeyChord::new(cmd, K::Char(b','))),
            Self::NewWindow => Some(KeyChord::new(cmd, K::Char(b'n'))),
            Self::CloseWindow => Some(KeyChord::new(cmd_shift, K::Char(b'w'))),
            Self::NewTab => Some(KeyChord::new(cmd, K::Char(b't'))),
            Self::ReopenClosedTab => Some(KeyChord::new(cmd_shift, K::Char(b't'))),
            Self::ClosePane => Some(KeyChord::new(cmd, K::Char(b'w'))),
            Self::SplitRight => Some(KeyChord::new(cmd, K::Char(b'd'))),
            Self::SplitDown => Some(KeyChord::new(cmd_shift, K::Char(b'd'))),
            Self::ToggleZoomPane => Some(KeyChord::new(cmd_shift, K::Enter)),
            Self::EqualizeSplits => Some(KeyChord::new(cmd_alt, K::Char(b'='))),
            Self::SwapPaneNext => Some(KeyChord::new(cmd_alt, K::Char(b'o'))),
            Self::DetachPane => Some(KeyChord::new(cmd_ctrl_shift, K::Char(b'd'))),
            Self::PrevTab => Some(KeyChord::new(cmd_shift, K::Char(b'['))),
            Self::NextTab => Some(KeyChord::new(cmd_shift, K::Char(b']'))),
            Self::PrevPane => Some(KeyChord::new(cmd, K::Char(b'['))),
            Self::NextPane => Some(KeyChord::new(cmd, K::Char(b']'))),
            Self::FocusPaneLeft => Some(KeyChord::new(cmd_alt, K::ArrowLeft)),
            Self::FocusPaneRight => Some(KeyChord::new(cmd_alt, K::ArrowRight)),
            Self::FocusPaneUp => Some(KeyChord::new(cmd_alt, K::ArrowUp)),
            Self::FocusPaneDown => Some(KeyChord::new(cmd_alt, K::ArrowDown)),
            Self::ResizePaneLeft => Some(KeyChord::new(cmd_ctrl_alt, K::ArrowLeft)),
            Self::ResizePaneRight => Some(KeyChord::new(cmd_ctrl_alt, K::ArrowRight)),
            Self::ResizePaneUp => Some(KeyChord::new(cmd_ctrl_alt, K::ArrowUp)),
            Self::ResizePaneDown => Some(KeyChord::new(cmd_ctrl_alt, K::ArrowDown)),
            Self::ToggleBroadcastInput => Some(KeyChord::new(cmd_alt, K::Char(b'i'))),
            Self::ToggleLockPane => Some(KeyChord::new(cmd_shift, K::Char(b'l'))),
            Self::ToggleAgentPanel => Some(KeyChord::new(cmd_shift, K::Char(b'a'))),
            Self::SendToAgent => Some(KeyChord::new(cmd_shift, K::Char(b'e'))),
            Self::NextAttention => Some(KeyChord::new(cmd_shift, K::Char(b'.'))),
            Self::OpenInlineAgent => None,
            Self::LinkHintMode => Some(KeyChord::new(cmd_shift, K::Char(b'u'))),
            Self::Copy => Some(KeyChord::new(cmd, K::Char(b'c'))),
            Self::Paste => Some(KeyChord::new(cmd, K::Char(b'v'))),
            Self::SelectAll => Some(KeyChord::new(cmd, K::Char(b'a'))),
            Self::Clear => Some(KeyChord::new(cmd, K::Char(b'k'))),
            Self::Find => Some(KeyChord::new(cmd, K::Char(b'f'))),
            Self::GlobalFind => Some(KeyChord::new(cmd_shift, K::Char(b'f'))),
            Self::UseSelectionForFind => Some(KeyChord::new(cmd, K::Char(b'e'))),
            Self::PrevBlock => Some(KeyChord::new(cmd, K::ArrowUp)),
            Self::NextBlock => Some(KeyChord::new(cmd, K::ArrowDown)),
            Self::FoldOutput => Some(KeyChord::new(cmd_alt, K::Char(b'['))),
            Self::UnfoldOutput => Some(KeyChord::new(cmd_alt, K::Char(b']'))),
            Self::ScrollPageUp => Some(KeyChord::new(ModMask::SHIFT, K::PageUp)),
            Self::ScrollPageDown => Some(KeyChord::new(ModMask::SHIFT, K::PageDown)),
            Self::ScrollHalfPageUp => Some(KeyChord::new(ModMask::ALT, K::PageUp)),
            Self::ScrollHalfPageDown => Some(KeyChord::new(ModMask::ALT, K::PageDown)),
            Self::ScrollToTop => {
                if is_macos {
                    Some(KeyChord::new(ModMask::SUPER, K::Home))
                } else {
                    Some(KeyChord::new(ModMask::SHIFT, K::Home))
                }
            }
            Self::ScrollToBottom => {
                if is_macos {
                    Some(KeyChord::new(ModMask::SUPER, K::End))
                } else {
                    Some(KeyChord::new(ModMask::SHIFT, K::End))
                }
            }
            Self::ZoomIn => Some(KeyChord::new(cmd, K::Char(b'='))),
            Self::ZoomOut => Some(KeyChord::new(cmd, K::Char(b'-'))),
            Self::ZoomReset => Some(KeyChord::new(cmd, K::Char(b'0'))),
            Self::ToggleQuickTerminal => {
                if is_macos {
                    Some(KeyChord::new(ModMask::CTRL, K::Char(b'`')))
                } else {
                    None
                }
            }
        }
    }

    /// 返回动作对应的 `MenuCommand`（若有）。
    #[allow(dead_code)] // Phase 2 菜单同步使用
    pub(crate) const fn menu_cmd(self) -> Option<MenuCommand> {
        match self {
            Self::OpenSettings => Some(MenuCommand::Settings),
            Self::NewWindow => Some(MenuCommand::NewWindow),
            Self::CloseWindow => Some(MenuCommand::CloseWindow),
            Self::NewTab => Some(MenuCommand::NewTab),
            Self::ReopenClosedTab => Some(MenuCommand::ReopenClosedTab),
            Self::ClosePane => Some(MenuCommand::ClosePane),
            Self::SplitRight => Some(MenuCommand::SplitRight),
            Self::SplitDown => Some(MenuCommand::SplitDown),
            Self::ToggleZoomPane => Some(MenuCommand::ToggleZoomPane),
            Self::EqualizeSplits => Some(MenuCommand::EqualizeSplits),
            Self::SwapPaneNext => Some(MenuCommand::SwapPaneNext),
            Self::DetachPane => Some(MenuCommand::DetachPane),
            Self::PrevTab => Some(MenuCommand::PrevTab),
            Self::NextTab => Some(MenuCommand::NextTab),
            Self::PrevPane => Some(MenuCommand::PrevPane),
            Self::NextPane => Some(MenuCommand::NextPane),
            Self::FocusPaneLeft => Some(MenuCommand::FocusPaneLeft),
            Self::FocusPaneRight => Some(MenuCommand::FocusPaneRight),
            Self::FocusPaneUp => Some(MenuCommand::FocusPaneUp),
            Self::FocusPaneDown => Some(MenuCommand::FocusPaneDown),
            Self::ToggleBroadcastInput => Some(MenuCommand::ToggleBroadcastInput),
            Self::ToggleLockPane => Some(MenuCommand::ToggleLockPane),
            Self::ToggleAgentPanel => Some(MenuCommand::ToggleAgentPanel),
            Self::SendToAgent => Some(MenuCommand::SendToAgent),
            Self::NextAttention => Some(MenuCommand::NextAttention),
            Self::Copy => Some(MenuCommand::Copy),
            Self::Paste => Some(MenuCommand::Paste),
            Self::SelectAll => Some(MenuCommand::SelectAll),
            Self::Clear => Some(MenuCommand::Clear),
            Self::Find => Some(MenuCommand::Find),
            Self::GlobalFind => Some(MenuCommand::GlobalFind),
            Self::PrevBlock => Some(MenuCommand::PrevBlock),
            Self::NextBlock => Some(MenuCommand::NextBlock),
            Self::FoldOutput => Some(MenuCommand::FoldOutput),
            Self::UnfoldOutput => Some(MenuCommand::UnfoldOutput),
            Self::ZoomIn => Some(MenuCommand::ZoomIn),
            Self::ZoomOut => Some(MenuCommand::ZoomOut),
            Self::ZoomReset => Some(MenuCommand::ZoomReset),
            Self::ToggleQuickTerminal => Some(MenuCommand::ToggleQuickTerminal),
            Self::ResizePaneLeft
            | Self::ResizePaneRight
            | Self::ResizePaneUp
            | Self::ResizePaneDown
            | Self::OpenInlineAgent
            | Self::LinkHintMode
            | Self::UseSelectionForFind
            | Self::ScrollPageUp
            | Self::ScrollPageDown
            | Self::ScrollHalfPageUp
            | Self::ScrollHalfPageDown
            | Self::ScrollToTop
            | Self::ScrollToBottom => None,
        }
    }

    /// 由 `MenuCommand` 反查对应的可定制快捷键动作（`CloseTab(_)` 共用 `ClosePane` 的加速键展示）。
    pub(crate) const fn from_menu_cmd(cmd: MenuCommand) -> Option<Self> {
        Some(match cmd {
            MenuCommand::Settings => Self::OpenSettings,
            MenuCommand::NewWindow => Self::NewWindow,
            MenuCommand::CloseWindow => Self::CloseWindow,
            MenuCommand::NewTab => Self::NewTab,
            MenuCommand::ReopenClosedTab => Self::ReopenClosedTab,
            MenuCommand::ClosePane | MenuCommand::CloseTab(_) => Self::ClosePane,
            MenuCommand::SplitRight => Self::SplitRight,
            MenuCommand::SplitDown => Self::SplitDown,
            MenuCommand::ToggleZoomPane => Self::ToggleZoomPane,
            MenuCommand::EqualizeSplits => Self::EqualizeSplits,
            MenuCommand::SwapPaneNext => Self::SwapPaneNext,
            MenuCommand::DetachPane => Self::DetachPane,
            MenuCommand::PrevTab => Self::PrevTab,
            MenuCommand::NextTab => Self::NextTab,
            MenuCommand::PrevPane => Self::PrevPane,
            MenuCommand::NextPane => Self::NextPane,
            MenuCommand::FocusPaneLeft => Self::FocusPaneLeft,
            MenuCommand::FocusPaneRight => Self::FocusPaneRight,
            MenuCommand::FocusPaneUp => Self::FocusPaneUp,
            MenuCommand::FocusPaneDown => Self::FocusPaneDown,
            MenuCommand::ToggleBroadcastInput => Self::ToggleBroadcastInput,
            MenuCommand::ToggleLockPane => Self::ToggleLockPane,
            MenuCommand::ToggleAgentPanel => Self::ToggleAgentPanel,
            MenuCommand::SendToAgent => Self::SendToAgent,
            MenuCommand::NextAttention => Self::NextAttention,
            MenuCommand::Copy => Self::Copy,
            MenuCommand::Paste => Self::Paste,
            MenuCommand::SelectAll => Self::SelectAll,
            MenuCommand::Clear => Self::Clear,
            MenuCommand::Find => Self::Find,
            MenuCommand::GlobalFind => Self::GlobalFind,
            MenuCommand::PrevBlock => Self::PrevBlock,
            MenuCommand::NextBlock => Self::NextBlock,
            MenuCommand::FoldOutput => Self::FoldOutput,
            MenuCommand::UnfoldOutput => Self::UnfoldOutput,
            MenuCommand::ZoomIn => Self::ZoomIn,
            MenuCommand::ZoomOut => Self::ZoomOut,
            MenuCommand::ZoomReset => Self::ZoomReset,
            MenuCommand::ToggleQuickTerminal => Self::ToggleQuickTerminal,
            _ => return None,
        })
    }

    /// 返回动作的完整声明式元数据（供设置页展示与搜索过滤）。
    pub(crate) fn spec(self) -> ShortcutSpec {
        use ShortcutGroup as G;
        let (group, title, keywords) = match self {
            Self::OpenSettings => (G::DisplayAndSettings, tr("打开设置", "Open Settings"), "settings preferences config 设置 偏好"),
            Self::NewWindow => (G::TabsAndPanes, tr("新建独立窗口", "New Window"), "new window 新建 窗口"),
            Self::CloseWindow => (G::TabsAndPanes, tr("关闭当前窗口", "Close Window"), "close window 关闭 窗口"),
            Self::NewTab => (G::TabsAndPanes, tr("新建终端标签", "New Terminal Tab"), "new tab terminal 新建 标签 终端"),
            Self::ReopenClosedTab => (G::TabsAndPanes, tr("恢复标签", "Reopen Closed Tab"), "reopen closed tab 恢复 关闭 标签"),
            Self::ClosePane => (G::TabsAndPanes, tr("关闭当前窗格 / 标签", "Close Current Pane / Tab"), "close pane tab 关闭 窗格 标签"),
            Self::SplitRight => (G::TabsAndPanes, tr("向右拆分", "Split Right"), "split right horizontal 向右 拆分 分屏"),
            Self::SplitDown => (G::TabsAndPanes, tr("向下拆分", "Split Down"), "split down vertical 向下 拆分 分屏"),
            Self::ToggleZoomPane => (G::TabsAndPanes, tr("放大 / 还原当前窗格", "Zoom / Restore Current Pane"), "zoom maximize restore pane 放大 最大化 还原 窗格"),
            Self::EqualizeSplits => (G::TabsAndPanes, tr("均分窗格", "Equalize Panes"), "equalize balance split pane 均分 平衡 分屏 窗格"),
            Self::SwapPaneNext => (G::TabsAndPanes, tr("与下一窗格互换位置", "Swap with Next Pane"), "swap pane next 互换 交换 窗格"),
            Self::DetachPane => (G::TabsAndPanes, tr("拆出为独立标签", "Detach Pane to New Tab"), "detach pane tab 拆出 独立 标签"),
            Self::PrevTab => (G::TabsAndPanes, tr("切换到上一个标签", "Previous Tab"), "previous prev tab 上一个 标签"),
            Self::NextTab => (G::TabsAndPanes, tr("切换到下一个标签", "Next Tab"), "next tab 下一个 标签"),
            Self::PrevPane => (G::TabsAndPanes, tr("切换到上一个窗格", "Previous Pane"), "previous prev pane 上一个 窗格"),
            Self::NextPane => (G::TabsAndPanes, tr("切换到下一个窗格", "Next Pane"), "next pane 下一个 窗格"),
            Self::FocusPaneLeft => (G::TabsAndPanes, tr("切换到左侧窗格", "Focus Left Pane"), "focus left pane 切换 左侧 窗格"),
            Self::FocusPaneRight => (G::TabsAndPanes, tr("切换到右侧窗格", "Focus Right Pane"), "focus right pane 切换 右侧 窗格"),
            Self::FocusPaneUp => (G::TabsAndPanes, tr("切换到上方窗格", "Focus Upper Pane"), "focus up upper pane 切换 上方 窗格"),
            Self::FocusPaneDown => (G::TabsAndPanes, tr("切换到下方窗格", "Focus Lower Pane"), "focus down lower pane 切换 下方 窗格"),
            Self::ResizePaneLeft => (G::TabsAndPanes, tr("向左调整窗格比例", "Resize Pane Left"), "resize pane left 调整 窗格 比例 宽度"),
            Self::ResizePaneRight => (G::TabsAndPanes, tr("向右调整窗格比例", "Resize Pane Right"), "resize pane right 调整 窗格 比例 宽度"),
            Self::ResizePaneUp => (G::TabsAndPanes, tr("向上调整窗格比例", "Resize Pane Up"), "resize pane up 调整 窗格 比例 高度"),
            Self::ResizePaneDown => (G::TabsAndPanes, tr("向下调整窗格比例", "Resize Pane Down"), "resize pane down 调整 窗格 比例 高度"),
            Self::ToggleBroadcastInput => (G::TabsAndPanes, tr("广播输入到所有窗格", "Broadcast Input to All Panes"), "broadcast input all panes 广播 输入 所有 窗格"),
            Self::ToggleLockPane => (G::TabsAndPanes, tr("锁定 / 解锁当前窗格", "Lock / Unlock Pane"), "lock unlock pane external write 锁定 解锁 窗格"),
            Self::ToggleAgentPanel => (G::TabsAndPanes, tr("切换 Agent 面板", "Toggle Agent Panel"), "agent panel sidebar 面板 侧栏"),
            Self::SendToAgent => (G::TabsAndPanes, tr("发送选区 / 命令给 Agent", "Send Selection / Command to Agent"), "send agent selection command 发送 选区 命令"),
            Self::NextAttention => (G::TabsAndPanes, tr("跳到需要关注的终端", "Jump to Terminal Needing Attention"), "attention jump alert 关注 跳转 通知"),
            Self::OpenInlineAgent => (G::TabsAndPanes, tr("呼出终端快捷指令", "Open Inline Commands"), "agent inline prompt commands question bang 问号 快捷指令 行内 终端"),
            Self::LinkHintMode => (G::FindAndNavigation, tr("键盘选择链接 / 路径", "Link / Path Hint Mode"), "link hint url path 链接 路径 键盘"),
            Self::Copy => (G::FindAndNavigation, tr("复制", "Copy"), "copy clipboard 复制 剪贴板"),
            Self::Paste => (G::FindAndNavigation, tr("粘贴", "Paste"), "paste clipboard 粘贴 剪贴板"),
            Self::SelectAll => (G::FindAndNavigation, tr("全选", "Select All"), "select all 全选"),
            Self::Clear => (G::FindAndNavigation, tr("清空屏幕与回滚", "Clear Screen & Scrollback"), "clear screen scrollback 清屏 清空 回滚"),
            Self::Find => (G::FindAndNavigation, tr("在回滚缓冲中查找", "Find in Scrollback"), "find search scrollback 查找 搜索 回滚"),
            Self::GlobalFind => (G::FindAndNavigation, tr("全局查找（跨标签 / 窗格）", "Global Find (Across Tabs & Panes)"), "global find search all tabs 全局 查找 搜索"),
            Self::UseSelectionForFind => (G::FindAndNavigation, tr("用选中文本查找", "Use Selection for Find"), "selection find 选中 查找"),
            Self::PrevBlock => (G::FindAndNavigation, tr("跳转到上一条命令", "Jump to Previous Command"), "previous command block 上一条 命令 跳转"),
            Self::NextBlock => (G::FindAndNavigation, tr("跳转到下一条命令", "Jump to Next Command"), "next command block 下一条 命令 跳转"),
            Self::FoldOutput => (G::FindAndNavigation, tr("折叠命令输出", "Fold Command Output"), "fold collapse output block 折叠 输出"),
            Self::UnfoldOutput => (G::FindAndNavigation, tr("展开命令输出", "Unfold Command Output"), "unfold expand output block 展开 输出"),
            Self::ScrollPageUp => (G::FindAndNavigation, tr("向上滚回一页", "Scroll Page Up"), "scroll page up 向上 滚回 整页"),
            Self::ScrollPageDown => (G::FindAndNavigation, tr("向下滚回一页", "Scroll Page Down"), "scroll page down 向下 滚回 整页"),
            Self::ScrollHalfPageUp => (G::FindAndNavigation, tr("向上滚回半页", "Scroll Half Page Up"), "scroll half page up 向上 半页"),
            Self::ScrollHalfPageDown => (G::FindAndNavigation, tr("向下滚回半页", "Scroll Half Page Down"), "scroll half page down 向下 半页"),
            Self::ScrollToTop => (G::FindAndNavigation, tr("滚回历史顶部", "Scroll to Top"), "scroll top home 顶部 滚回"),
            Self::ScrollToBottom => (G::FindAndNavigation, tr("滚回历史底部", "Scroll to Bottom"), "scroll bottom end 底部 滚回"),
            Self::ZoomIn => (G::DisplayAndSettings, tr("放大", "Zoom In"), "zoom in bigger 放大 缩放"),
            Self::ZoomOut => (G::DisplayAndSettings, tr("缩小", "Zoom Out"), "zoom out smaller 缩小 缩放"),
            Self::ZoomReset => (G::DisplayAndSettings, tr("实际大小", "Actual Size"), "zoom reset actual size 实际 大小 重置 缩放"),
            Self::ToggleQuickTerminal => (G::GlobalHotkey, tr("显示 / 隐藏下拉终端（全局）", "Toggle Quick Terminal (Global)"), "quick terminal quake dropdown shortcut hotkey 下拉 终端 全局 快捷键 热键"),
        };
        ShortcutSpec {
            id: self.id(),
            group,
            menu_cmd: self.menu_cmd(),
            default_mac: self.default_chord_for(true),
            default_other: self.default_chord_for(false),
            scope: self.scope(),
            title,
            keywords,
        }
    }
}

/// 将旧版 `QuickTerminalHotkey` 4 档枚举转换为 `Option<KeyChord>`。
pub(crate) const fn legacy_quick_hotkey_to_chord(hotkey: QuickTerminalHotkey) -> Option<KeyChord> {
    match hotkey {
        QuickTerminalHotkey::Off => None,
        QuickTerminalHotkey::CtrlGrave => Some(KeyChord::new(ModMask::CTRL, KeySpec::Char(b'`'))),
        QuickTerminalHotkey::OptionSpace => Some(KeyChord::new(ModMask::ALT, KeySpec::Space)),
        QuickTerminalHotkey::CtrlSpace => Some(KeyChord::new(ModMask::CTRL, KeySpec::Space)),
    }
}

/// 若 `Option<KeyChord>` 恰好对应旧版 4 档之一则返回对应枚举，否则返回 `None`。
pub(crate) const fn chord_to_legacy_quick_hotkey(
    chord: Option<KeyChord>,
) -> Option<QuickTerminalHotkey> {
    match chord {
        None => Some(QuickTerminalHotkey::Off),
        Some(KeyChord {
            mods: ModMask::CTRL,
            key: KeySpec::Char(b'`'),
        }) => Some(QuickTerminalHotkey::CtrlGrave),
        Some(KeyChord {
            mods: ModMask::ALT,
            key: KeySpec::Space,
        }) => Some(QuickTerminalHotkey::OptionSpace),
        Some(KeyChord {
            mods: ModMask::CTRL,
            key: KeySpec::Space,
        }) => Some(QuickTerminalHotkey::CtrlSpace),
        _ => None,
    }
}

/// 运行期快捷键查找表（通过 `Arc<ShortcutMap>` 在多窗口间零拷贝共享）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShortcutMap {
    /// 正向索引：`action.index() -> Option<KeyChord>`（`O(1)`）。
    by_action: [Option<KeyChord>; ShortcutAction::COUNT],
    /// 反向排序数组（不含 `Global` 动作）：按 `(KeyChord, ShortcutAction)` 升序，二分查找零堆分配。
    by_chord: Vec<(KeyChord, ShortcutAction)>,
    /// 预格式化的展示标签缓存（仅在重建时生成，绘制与 Tooltip 零分配借用 `&str`）。
    labels: Box<[String; ShortcutAction::COUNT]>,
}

impl ShortcutMap {
    /// 从 `TincPrefs` 构建当前平台生效的快捷键映射（自动兼容旧 `quickTerminalHotkey` 字段）。
    pub(crate) fn from_prefs(prefs: &TincPrefs) -> Self {
        Self::from_prefs_for(prefs, cfg!(target_os = "macos"))
    }

    /// 从 `TincPrefs` 按指定平台构建快捷键映射（便于跨平台单元测试）。
    pub(crate) fn from_prefs_for(prefs: &TincPrefs, is_macos: bool) -> Self {
        let mut by_action = [None; ShortcutAction::COUNT];
        for action in ShortcutAction::ALL {
            by_action[action.index()] = action.default_chord_for(is_macos);
        }
        // 旧字段 `quickTerminalHotkey` 向后兼容：若 `shortcuts` 中未显式覆盖 `quickTerminal.toggle`，沿用旧枚举值。
        if !prefs
            .shortcuts
            .contains_key(ShortcutAction::ToggleQuickTerminal.id())
        {
            by_action[ShortcutAction::ToggleQuickTerminal.index()] =
                legacy_quick_hotkey_to_chord(prefs.quick_terminal_hotkey);
        }
        for (id, raw) in &prefs.shortcuts {
            let Some(action) = ShortcutAction::from_id(id) else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                by_action[action.index()] = None;
            } else if let Some(chord) = KeyChord::parse(trimmed) {
                by_action[action.index()] = Some(chord);
            }
        }
        Self::build(by_action, is_macos)
    }

    fn build(
        mut by_action: [Option<KeyChord>; ShortcutAction::COUNT],
        is_macos: bool,
    ) -> Self {
        let mut by_chord = Vec::with_capacity(ShortcutAction::COUNT);
        for action in ShortcutAction::ALL {
            if action.scope() == ShortcutScope::Global {
                continue;
            }
            if let Some(chord) = by_action[action.index()] {
                by_chord.push((chord, action));
            }
        }
        by_chord.sort_unstable();
        // 手改 config 可能出现同一组合键绑定到多个动作：按动作枚举顺序保留第一项，
        // 其余置空，避免 `lookup` 静默按枚举顺序命中、设置页却同时显示两个绑定。
        let mut deduped = Vec::with_capacity(by_chord.len());
        let mut previous: Option<KeyChord> = None;
        for (chord, action) in by_chord {
            if previous == Some(chord) {
                by_action[action.index()] = None;
            } else {
                previous = Some(chord);
                deduped.push((chord, action));
            }
        }
        let by_chord = deduped;

        let labels_vec: Vec<String> = ShortcutAction::ALL
            .into_iter()
            .map(|action| match by_action[action.index()] {
                Some(chord) => chord.format_display(is_macos),
                None => String::new(),
            })
            .collect();
        let labels: Box<[String; ShortcutAction::COUNT]> = labels_vec
            .into_boxed_slice()
            .try_into()
            .expect("labels length matches ShortcutAction::COUNT");

        Self {
            by_action,
            by_chord,
            labels,
        }
    }

    /// `O(1)` 查询某动作当前绑定的组合键。
    #[inline]
    pub(crate) fn chord(&self, action: ShortcutAction) -> Option<KeyChord> {
        self.by_action[action.index()]
    }

    /// `O(1)` 返回预格式化展示标签（未绑定时返回 `""`，零堆分配）。
    #[inline]
    pub(crate) fn label(&self, action: ShortcutAction) -> &str {
        &self.labels[action.index()]
    }

    /// 判断某动作当前绑定是否偏离指定平台的默认值。
    #[inline]
    pub(crate) fn is_customized(&self, action: ShortcutAction, is_macos: bool) -> bool {
        self.by_action[action.index()] != action.default_chord_for(is_macos)
    }

    /// 判断是否存在任意偏离默认值的自定义快捷键。
    pub(crate) fn has_any_override(&self, is_macos: bool) -> bool {
        ShortcutAction::ALL
            .into_iter()
            .any(|a| self.is_customized(a, is_macos))
    }

    /// 判断 `chord` 是否匹配指定动作（含 `ZoomIn` 的 `Cmd+Shift+=` 兼容）。
    #[inline]
    pub(crate) fn matches(&self, action: ShortcutAction, chord: KeyChord) -> bool {
        if self.by_action[action.index()] == Some(chord) {
            return true;
        }
        action == ShortcutAction::ZoomIn
            && chord.key == KeySpec::Char(b'=')
            && chord.mods.shift()
            && self.by_action[action.index()]
                == Some(KeyChord::new(
                    chord.mods.difference(ModMask::SHIFT),
                    KeySpec::Char(b'='),
                ))
    }

    /// 热路径零堆分配反向查表：在给定作用域下按 `KeyChord` 查找对应动作。
    ///
    /// - `ShortcutScope::Window` 仅匹配窗口级动作（如设置窗内）；
    /// - `ShortcutScope::Terminal` 匹配窗口级与终端级动作（优先精确匹配）；
    /// - 兼容美式键盘按 `Cmd++`（即 `Cmd+Shift+=`）触发默认绑定在 `Cmd+=` 的 `ZoomIn`（前提是 `Cmd+Shift+=` 未被显式绑定到其他动作）。
    pub(crate) fn lookup(&self, chord: KeyChord, scope: ShortcutScope) -> Option<ShortcutAction> {
        if let Some(hit) = self.lookup_exact(chord, scope) {
            return Some(hit);
        }
        // `Cmd+Shift+=`（美式键盘 `+`）兼容 `ZoomIn` 默认 `Cmd+=`
        if chord.key == KeySpec::Char(b'=') && chord.mods.shift() {
            let unshifted = KeyChord::new(chord.mods.difference(ModMask::SHIFT), KeySpec::Char(b'='));
            if self.lookup_exact(unshifted, scope) == Some(ShortcutAction::ZoomIn) {
                return Some(ShortcutAction::ZoomIn);
            }
        }
        None
    }

    fn lookup_exact(&self, chord: KeyChord, scope: ShortcutScope) -> Option<ShortcutAction> {
        let idx = self.by_chord.partition_point(|&(k, _)| k < chord);
        for &(k, action) in &self.by_chord[idx..] {
            if k != chord {
                break;
            }
            let allowed = match scope {
                ShortcutScope::Global => action.scope() == ShortcutScope::Global,
                ShortcutScope::Window => action.scope() == ShortcutScope::Window,
                ShortcutScope::Terminal => {
                    matches!(action.scope(), ShortcutScope::Window | ShortcutScope::Terminal)
                }
            };
            if allowed {
                return Some(action);
            }
        }
        None
    }

    /// 查询某 `MenuCommand` 对应的 macOS `NSMenuItem` 加速键 `(keyEquivalent, modifierMask)`（零堆分配）。
    pub(crate) fn menu_key_equivalent(&self, cmd: MenuCommand) -> (&'static str, usize) {
        if cmd == MenuCommand::Cut {
            return ("x", APPKIT_MOD_COMMAND);
        }
        if cmd == MenuCommand::ToggleQuickTerminal {
            return ("", 0);
        }
        let Some(action) = ShortcutAction::from_menu_cmd(cmd) else {
            return ("", 0);
        };
        self.chord(action)
            .map_or(("", 0), KeyChord::to_macos_menu_equivalent)
    }

    /// 导出相对指定平台默认值的稀疏覆盖映射（未修改不写入，显式禁绑记为 `""`）。
    #[allow(dead_code)] // Phase 3 设置页保存使用
    pub(crate) fn to_sparse_overrides(&self, is_macos: bool) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for action in ShortcutAction::ALL {
            let cur = self.by_action[action.index()];
            let def = action.default_chord_for(is_macos);
            if cur != def {
                let val = cur.map_or_else(String::new, KeyChord::to_canonical_string);
                out.insert(action.id().to_owned(), val);
            }
        }
        out
    }
}

/// 设置页快捷键录制态的待确认提示（禁止绑定 / 内部动作冲突 / 终端或系统高危预警）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutPending {
    /// 禁止绑定（展示原因，保持录制态）。
    Forbidden(BindingForbiddenReason),
    /// 与应用内另一个动作冲突（可点击「替换」或再次按下确认）。
    Conflict {
        chord: KeyChord,
        other: ShortcutAction,
    },
    /// 存在终端或系统保留键风险（可点击「仍要绑定」或再次按下确认）。
    Warning {
        chord: KeyChord,
        reason: BindingWarningReason,
    },
}

/// 设置页当前正在录制的快捷键状态（存放于已装箱的 `Box<SettingsUi>` 中，对 `TincApp` 增量 0 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShortcutRecorder {
    pub action: ShortcutAction,
    pub pending: Option<ShortcutPending>,
}

/// 将单条动作的新绑定（`Some(chord)` 或 `None` 禁绑）以稀疏 diff 写入 `TincPrefs`；
/// 等于平台默认值时自动移除条目，并保持 `quick_terminal_hotkey` 旧字段兼容。
pub(crate) fn apply_shortcut_override(
    prefs: &mut TincPrefs,
    action: ShortcutAction,
    chord: Option<KeyChord>,
    is_macos: bool,
) {
    let def = action.default_chord_for(is_macos);
    if chord == def {
        prefs.shortcuts.remove(action.id());
    } else {
        let encoded = chord.map_or_else(String::new, KeyChord::to_canonical_string);
        prefs.shortcuts.insert(action.id().to_owned(), encoded);
    }
    if action == ShortcutAction::ToggleQuickTerminal {
        if let Some(legacy) = chord_to_legacy_quick_hotkey(chord) {
            prefs.quick_terminal_hotkey = legacy;
        } else if chord == def {
            prefs.quick_terminal_hotkey = QuickTerminalHotkey::platform_default();
        }
    }
}

/// 一键恢复全部快捷键为默认值（清空稀疏覆盖并还原旧版下拉终端热键字段）。
pub(crate) fn reset_all_shortcuts(prefs: &mut TincPrefs) {
    prefs.shortcuts.clear();
    prefs.quick_terminal_hotkey = QuickTerminalHotkey::platform_default();
}

/// 禁止绑定的具体原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingForbiddenReason {
    /// 无修饰键的普通字符（会吞掉正常终端打字）。
    BareCharacter,
    /// 仅带 `Shift` 的普通字符（会吞掉大写字母与符号输入）。
    ShiftOnlyCharacter,
    /// 无修饰键的编辑/方向/控制键（如 `Enter`/`Tab`/`Backspace`/`Esc`/方向键）。
    BareEditingKey,
    /// 系统级不可拦截或强烈保留热键（如 `⌘Tab`/`⌘Space`/`⌃⌘Q`/`⌃⌘Space`）。
    SystemReserved,
    /// 全局热键必须包含至少一个 `Ctrl`/`Opt`/`Cmd` 修饰键，或是功能键 `F1..=F20`。
    GlobalNeedsModifier,
}

/// 允许绑定但需向用户给出风险提示的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingWarningReason {
    /// 纯 `Ctrl+单键` 会与终端控制序列（`Ctrl+C`/`Ctrl+D`/`Ctrl+Z`/tmux/vim/`hc` `Ctrl+\`）冲突。
    TerminalCtrlKey,
    /// 纯 `Opt+单键` 会与当前启用的 `option_as_meta` ESC 前缀冲突。
    OptionAsMetaConflict,
    /// 与 macOS 标准应用/窗口菜单保留键（`⌘Q`/`⌘H`/`⌥⌘H`/`⌘M`/`⌃⌘F`）重叠。
    SystemAppMenuKey,
}

/// 快捷键绑定合法性与冲突校验结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingCheck {
    /// 完全合法，可直接绑定。
    Ok,
    /// 禁止绑定。
    Forbidden(BindingForbiddenReason),
    /// 与应用内另一个动作冲突。
    Conflict(ShortcutAction),
    /// 允许绑定，但存在终端或系统级冲突风险，需提示用户确认。
    Warning(BindingWarningReason),
}

/// 校验将 `chord` 绑定到 `action` 的合法性、内部冲突与终端/系统风险。
pub(crate) fn validate_binding(
    map: &ShortcutMap,
    action: ShortcutAction,
    chord: KeyChord,
    option_as_meta: OptionAsMeta,
) -> BindingCheck {
    let is_fn = matches!(chord.key, KeySpec::F(_));
    let is_char = matches!(chord.key, KeySpec::Char(_));
    let m = chord.mods;

    // 1. 禁止裸字符、纯 Shift 字符与无修饰编辑键
    if is_char && m.is_empty() {
        return BindingCheck::Forbidden(BindingForbiddenReason::BareCharacter);
    }
    if is_char && m == ModMask::SHIFT {
        return BindingCheck::Forbidden(BindingForbiddenReason::ShiftOnlyCharacter);
    }
    if !is_char && !is_fn && m.is_empty() {
        return BindingCheck::Forbidden(BindingForbiddenReason::BareEditingKey);
    }

    // 2. 全局热键必须带非 Shift 修饰键或是功能键
    if action.scope() == ShortcutScope::Global
        && !is_fn
        && !m.ctrl()
        && !m.alt()
        && !m.super_key()
    {
        return BindingCheck::Forbidden(BindingForbiddenReason::GlobalNeedsModifier);
    }

    // 3. 系统不可拦截热键
    let system_reserved = (m == ModMask::SUPER
        && matches!(chord.key, KeySpec::Tab | KeySpec::Space))
        || (m == ModMask::CTRL.union(ModMask::SUPER)
            && matches!(chord.key, KeySpec::Char(b'q') | KeySpec::Space))
        || (m == ModMask::SHIFT.union(ModMask::SUPER)
            && matches!(chord.key, KeySpec::Char(b'3' | b'4' | b'5')));
    if system_reserved {
        return BindingCheck::Forbidden(BindingForbiddenReason::SystemReserved);
    }

    // 4. 内部动作冲突检测（跳过自身；Global 与非 Global 可按实际需求同样提示冲突）
    for other in ShortcutAction::ALL {
        if other != action && map.chord(other) == Some(chord) {
            return BindingCheck::Conflict(other);
        }
    }

    // 5. macOS 标准应用/窗口菜单保留键预警
    let is_app_menu_reserved = (m == ModMask::SUPER
        && matches!(chord.key, KeySpec::Char(b'q' | b'h' | b'm')))
        || (m == ModMask::ALT.union(ModMask::SUPER) && chord.key == KeySpec::Char(b'h'))
        || (m == ModMask::CTRL.union(ModMask::SUPER) && chord.key == KeySpec::Char(b'f'));
    if is_app_menu_reserved {
        return BindingCheck::Warning(BindingWarningReason::SystemAppMenuKey);
    }

    // 6. 终端高危组合预警（仅针对非 Global 的应用内快捷键）
    if action.scope() != ShortcutScope::Global {
        if m == ModMask::CTRL && !is_fn {
            return BindingCheck::Warning(BindingWarningReason::TerminalCtrlKey);
        }
        if m == ModMask::ALT && option_as_meta != OptionAsMeta::None && !is_fn {
            return BindingCheck::Warning(BindingWarningReason::OptionAsMetaConflict);
        }
    }

    BindingCheck::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_chord_is_compact_four_bytes() {
        assert_eq!(std::mem::size_of::<KeySpec>(), 2);
        assert_eq!(std::mem::size_of::<KeyChord>(), 4);
    }

    #[test]
    fn action_ids_are_unique_and_roundtrip() {
        let mut seen = std::collections::HashSet::new();
        for (i, action) in ShortcutAction::ALL.into_iter().enumerate() {
            assert_eq!(action.index(), i);
            assert!(
                seen.insert(action.id()),
                "duplicate shortcut action id: {}",
                action.id()
            );
            assert_eq!(ShortcutAction::from_id(action.id()), Some(action));
        }
        assert_eq!(seen.len(), ShortcutAction::COUNT);
    }

    #[test]
    fn chord_parse_and_format_roundtrip_with_aliases_and_shift_symbols() {
        let cases = [
            ("Cmd+Shift+D", "Shift+Cmd+D", "⇧⌘D"),
            ("Super+Shift+d", "Shift+Cmd+D", "⇧⌘D"),
            ("Ctrl+`", "Ctrl+`", "⌃`"),
            ("Control+Grave", "Ctrl+`", "⌃`"),
            ("Opt+Space", "Opt+Space", "⌥Space"),
            ("Alt+Option+ArrowLeft", "Opt+ArrowLeft", "⌥←"),
            ("Cmd+Return", "Cmd+Enter", "⌘↩"),
            ("Cmd++", "Cmd+=", "⌘="),
            ("Cmd+Shift++", "Shift+Cmd+=", "⇧⌘="),
            ("Cmd+Shift+{", "Shift+Cmd+[", "⇧⌘["),
            ("Ctrl+Opt+Shift+Cmd+F12", "Ctrl+Opt+Shift+Cmd+F12", "⌃⌥⇧⌘F12"),
        ];
        for (input, expected_canonical, expected_mac_display) in cases {
            let chord = KeyChord::parse(input).unwrap_or_else(|| panic!("failed to parse {input}"));
            let canonical = chord.to_canonical_string();
            assert_eq!(canonical, expected_canonical, "canonical mismatch for {input}");
            assert_eq!(KeyChord::parse(&canonical), Some(chord));
            assert_eq!(chord.format_display(true), expected_mac_display);
        }
        assert_eq!(KeyChord::parse(""), None);
        assert_eq!(KeyChord::parse("   "), None);
        assert_eq!(KeyChord::parse("UnknownMod+A"), None);
    }

    #[test]
    fn default_mac_map_has_no_duplicate_in_app_chords_and_zoom_in_compat() {
        let prefs = TincPrefs::default();
        let map = ShortcutMap::from_prefs_for(&prefs, true);

        // 验证默认 macOS 映射中不存在非全局键冲突
        for w in map.by_chord.windows(2) {
            assert_ne!(
                w[0].0, w[1].0,
                "duplicate default chord {:?} for {:?} and {:?}",
                w[0].0, w[0].1, w[1].1
            );
        }

        // `Cmd+=` 与 `Cmd+Shift+=`（美式 `+`）均应命中 ZoomIn
        let cmd_eq = KeyChord::new(ModMask::SUPER, KeySpec::Char(b'='));
        let cmd_plus = KeyChord::new(ModMask::SUPER.union(ModMask::SHIFT), KeySpec::Char(b'='));
        assert_eq!(
            map.lookup(cmd_eq, ShortcutScope::Terminal),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            map.lookup(cmd_plus, ShortcutScope::Terminal),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            map.lookup(cmd_plus, ShortcutScope::Window),
            Some(ShortcutAction::ZoomIn)
        );

        // 设置窗作用域不应命中终端专属快捷键（如 NewTab），但应命中 OpenSettings
        let cmd_t = KeyChord::new(ModMask::SUPER, KeySpec::Char(b't'));
        let cmd_comma = KeyChord::new(ModMask::SUPER, KeySpec::Char(b','));
        assert_eq!(map.lookup(cmd_t, ShortcutScope::Window), None);
        assert_eq!(
            map.lookup(cmd_t, ShortcutScope::Terminal),
            Some(ShortcutAction::NewTab)
        );
        assert_eq!(
            map.lookup(cmd_comma, ShortcutScope::Window),
            Some(ShortcutAction::OpenSettings)
        );
    }

    #[test]
    fn sparse_overrides_and_legacy_quick_hotkey_migration() {
        let mut prefs = TincPrefs::default();
        prefs.quick_terminal_hotkey = QuickTerminalHotkey::OptionSpace;
        let map = ShortcutMap::from_prefs_for(&prefs, true);
        assert_eq!(
            map.chord(ShortcutAction::ToggleQuickTerminal),
            Some(KeyChord::new(ModMask::ALT, KeySpec::Space))
        );

        // `shortcuts` 中显式指定 `quickTerminal.toggle` 覆盖旧枚举
        prefs
            .shortcuts
            .insert("quickTerminal.toggle".to_owned(), "Ctrl+Opt+Space".to_owned());
        prefs
            .shortcuts
            .insert("tab.new".to_owned(), "Opt+Cmd+T".to_owned());
        prefs
            .shortcuts
            .insert("pane.splitDown".to_owned(), String::new());
        let map2 = ShortcutMap::from_prefs_for(&prefs, true);
        assert_eq!(
            map2.chord(ShortcutAction::ToggleQuickTerminal),
            Some(KeyChord::new(
                ModMask::CTRL.union(ModMask::ALT),
                KeySpec::Space
            ))
        );
        assert_eq!(
            map2.chord(ShortcutAction::NewTab),
            Some(KeyChord::new(
                ModMask::ALT.union(ModMask::SUPER),
                KeySpec::Char(b't')
            ))
        );
        assert_eq!(map2.chord(ShortcutAction::SplitDown), None);

        let sparse = map2.to_sparse_overrides(true);
        assert_eq!(sparse.len(), 3);
        assert_eq!(sparse.get("tab.new").map(String::as_str), Some("Opt+Cmd+T"));
        assert_eq!(sparse.get("pane.splitDown").map(String::as_str), Some(""));
        assert_eq!(
            sparse.get("quickTerminal.toggle").map(String::as_str),
            Some("Ctrl+Opt+Space")
        );
    }

    #[test]
    fn validate_binding_catches_forbidden_conflicts_and_warnings() {
        let map = ShortcutMap::from_prefs_for(&TincPrefs::default(), true);

        // 裸字符 / 纯 Shift 字符 / 无修饰编辑键 -> Forbidden
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::NONE, KeySpec::Char(b'a')),
                OptionAsMeta::Left
            ),
            BindingCheck::Forbidden(BindingForbiddenReason::BareCharacter)
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::SHIFT, KeySpec::Char(b'a')),
                OptionAsMeta::Left
            ),
            BindingCheck::Forbidden(BindingForbiddenReason::ShiftOnlyCharacter)
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::NONE, KeySpec::Enter),
                OptionAsMeta::Left
            ),
            BindingCheck::Forbidden(BindingForbiddenReason::BareEditingKey)
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::SUPER, KeySpec::Tab),
                OptionAsMeta::Left
            ),
            BindingCheck::Forbidden(BindingForbiddenReason::SystemReserved)
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::ToggleQuickTerminal,
                KeyChord::new(ModMask::SHIFT, KeySpec::Space),
                OptionAsMeta::Left
            ),
            BindingCheck::Forbidden(BindingForbiddenReason::GlobalNeedsModifier)
        );

        // 内部冲突：Cmd+W 已被 ClosePane 占用
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::SUPER, KeySpec::Char(b'w')),
                OptionAsMeta::Left
            ),
            BindingCheck::Conflict(ShortcutAction::ClosePane)
        );
        // 绑回自身当前键不算冲突
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::SUPER, KeySpec::Char(b't')),
                OptionAsMeta::Left
            ),
            BindingCheck::Ok
        );

        // 终端高危预警：Ctrl+C、Opt+X（option_as_meta 开启）、Cmd+Q
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::CTRL, KeySpec::Char(b'c')),
                OptionAsMeta::Left
            ),
            BindingCheck::Warning(BindingWarningReason::TerminalCtrlKey)
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::ALT, KeySpec::Char(b'x')),
                OptionAsMeta::Left
            ),
            BindingCheck::Warning(BindingWarningReason::OptionAsMetaConflict)
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::ALT, KeySpec::Char(b'x')),
                OptionAsMeta::None
            ),
            BindingCheck::Ok
        );
        assert_eq!(
            validate_binding(
                &map,
                ShortcutAction::NewTab,
                KeyChord::new(ModMask::SUPER, KeySpec::Char(b'q')),
                OptionAsMeta::Left
            ),
            BindingCheck::Warning(BindingWarningReason::SystemAppMenuKey)
        );
    }

    #[test]
    fn open_inline_agent_shortcut_defaults_unbound_and_supports_custom_roundtrip() {
        let mut prefs = TincPrefs::default();
        let def_mac = ShortcutMap::from_prefs_for(&prefs, true);
        let def_other = ShortcutMap::from_prefs_for(&prefs, false);
        assert_eq!(ShortcutAction::OpenInlineAgent.id(), "agent.inlinePrompt");
        assert_eq!(ShortcutAction::OpenInlineAgent.scope(), ShortcutScope::Terminal);
        assert_eq!(ShortcutAction::OpenInlineAgent.menu_cmd(), None);
        assert_eq!(def_mac.chord(ShortcutAction::OpenInlineAgent), None);
        assert_eq!(def_other.chord(ShortcutAction::OpenInlineAgent), None);

        // 自定义绑定 Cmd+/：校验无冲突并可持久化往返
        let cmd_slash = KeyChord::new(ModMask::SUPER, KeySpec::Char(b'/'));
        assert_eq!(
            validate_binding(
                &def_mac,
                ShortcutAction::OpenInlineAgent,
                cmd_slash,
                OptionAsMeta::Left
            ),
            BindingCheck::Ok
        );
        // 与已占用的 Cmd+T 冲突检测正常
        assert_eq!(
            validate_binding(
                &def_mac,
                ShortcutAction::OpenInlineAgent,
                KeyChord::new(ModMask::SUPER, KeySpec::Char(b't')),
                OptionAsMeta::Left
            ),
            BindingCheck::Conflict(ShortcutAction::NewTab)
        );

        let canonical = cmd_slash.to_canonical_string();
        assert_eq!(KeyChord::parse(&canonical), Some(cmd_slash));
        prefs
            .shortcuts
            .insert(ShortcutAction::OpenInlineAgent.id().to_owned(), canonical);
        let custom = ShortcutMap::from_prefs_for(&prefs, true);
        assert_eq!(custom.chord(ShortcutAction::OpenInlineAgent), Some(cmd_slash));
        assert_eq!(
            custom.lookup(cmd_slash, ShortcutScope::Terminal),
            Some(ShortcutAction::OpenInlineAgent)
        );
    }

    #[test]
    fn menu_key_equivalent_respects_appkit_rules_and_special_keys() {
        let mut prefs = TincPrefs::default();
        // 1. 默认绑定：特殊键映射准确
        let def_map = ShortcutMap::from_prefs_for(&prefs, true);
        assert_eq!(
            def_map.menu_key_equivalent(MenuCommand::ToggleZoomPane),
            ("\r", APPKIT_MOD_COMMAND | APPKIT_MOD_SHIFT)
        );
        assert_eq!(
            def_map.menu_key_equivalent(MenuCommand::FocusPaneLeft),
            ("\u{F702}", APPKIT_MOD_COMMAND | APPKIT_MOD_OPTION)
        );
        assert_eq!(
            def_map.menu_key_equivalent(MenuCommand::PrevBlock),
            ("\u{F700}", APPKIT_MOD_COMMAND)
        );
        assert_eq!(
            def_map.menu_key_equivalent(MenuCommand::Cut),
            ("x", APPKIT_MOD_COMMAND)
        );
        // 全局下拉终端热键不挂到顶部菜单加速键
        assert_eq!(
            def_map.menu_key_equivalent(MenuCommand::ToggleQuickTerminal),
            ("", 0)
        );

        // 2. 改绑为纯 Opt、纯功能键 F2 或禁绑 -> 必须返回 ("", 0) 解绑菜单加速键
        prefs
            .shortcuts
            .insert("tab.new".to_owned(), "Opt+T".to_owned());
        prefs
            .shortcuts
            .insert("pane.splitRight".to_owned(), "F2".to_owned());
        prefs
            .shortcuts
            .insert("pane.splitDown".to_owned(), String::new());
        // 改绑为 Ctrl+Opt+N（包含 Ctrl）-> 允许挂到菜单
        prefs
            .shortcuts
            .insert("window.new".to_owned(), "Ctrl+Opt+N".to_owned());

        let custom = ShortcutMap::from_prefs_for(&prefs, true);
        assert_eq!(custom.menu_key_equivalent(MenuCommand::NewTab), ("", 0));
        assert_eq!(custom.menu_key_equivalent(MenuCommand::SplitRight), ("", 0));
        assert_eq!(custom.menu_key_equivalent(MenuCommand::SplitDown), ("", 0));
        assert_eq!(
            custom.menu_key_equivalent(MenuCommand::NewWindow),
            ("n", APPKIT_MOD_CONTROL | APPKIT_MOD_OPTION)
        );
    }

    #[test]
    fn carbon_hotkey_mapping_covers_keys_and_never_mixes_appkit_masks() {
        // 确认 Carbon 掩码与 AppKit 掩码数值完全独立
        assert_ne!(CARBON_CMD_KEY as usize, APPKIT_MOD_COMMAND);
        assert_ne!(CARBON_CONTROL_KEY as usize, APPKIT_MOD_CONTROL);
        assert_ne!(CARBON_OPTION_KEY as usize, APPKIT_MOD_OPTION);
        assert_ne!(CARBON_SHIFT_KEY as usize, APPKIT_MOD_SHIFT);

        // 常见组合键映射校验
        assert_eq!(
            KeyChord::parse("Ctrl+`").unwrap().to_carbon_hotkey(),
            Some((0x32, CARBON_CONTROL_KEY))
        );
        assert_eq!(
            KeyChord::parse("Opt+Space").unwrap().to_carbon_hotkey(),
            Some((0x31, CARBON_OPTION_KEY))
        );
        assert_eq!(
            KeyChord::parse("Cmd+Shift+Enter").unwrap().to_carbon_hotkey(),
            Some((0x24, CARBON_CMD_KEY | CARBON_SHIFT_KEY))
        );
        assert_eq!(
            KeyChord::parse("F12").unwrap().to_carbon_hotkey(),
            Some((0x6F, 0))
        );
        assert_eq!(
            KeyChord::parse("Ctrl+Cmd+ArrowUp").unwrap().to_carbon_hotkey(),
            Some((0x7E, CARBON_CONTROL_KEY | CARBON_CMD_KEY))
        );

        // 裸字符与纯 Shift 字符必须拒绝注册为 Carbon 全局热键
        assert_eq!(
            KeyChord::new(ModMask::NONE, KeySpec::Char(b'a')).to_carbon_hotkey(),
            None
        );
        assert_eq!(
            KeyChord::new(ModMask::SHIFT, KeySpec::Char(b'a')).to_carbon_hotkey(),
            None
        );
        assert_eq!(
            KeyChord::new(ModMask::NONE, KeySpec::Space).to_carbon_hotkey(),
            None
        );
        assert_eq!(
            KeyChord::new(ModMask::SHIFT, KeySpec::Space).to_carbon_hotkey(),
            None
        );
    }

    #[test]
    fn apply_override_and_reset_all_maintain_sparse_diff_and_legacy_sync() {
        let mut prefs = TincPrefs::default();
        let custom_tab = KeyChord::parse("Opt+Cmd+T").unwrap();
        apply_shortcut_override(&mut prefs, ShortcutAction::NewTab, Some(custom_tab), true);
        assert_eq!(prefs.shortcuts.get("tab.new").map(String::as_str), Some("Opt+Cmd+T"));

        // 恢复为默认值时自动从稀疏 map 删除
        apply_shortcut_override(
            &mut prefs,
            ShortcutAction::NewTab,
            ShortcutAction::NewTab.default_chord_for(true),
            true,
        );
        assert!(!prefs.shortcuts.contains_key("tab.new"));

        // 显式禁绑写入 ""
        apply_shortcut_override(&mut prefs, ShortcutAction::SplitDown, None, true);
        assert_eq!(prefs.shortcuts.get("pane.splitDown").map(String::as_str), Some(""));

        // 全局下拉终端热键双向同步旧字段
        apply_shortcut_override(
            &mut prefs,
            ShortcutAction::ToggleQuickTerminal,
            KeyChord::parse("Opt+Space"),
            true,
        );
        assert_eq!(prefs.quick_terminal_hotkey, QuickTerminalHotkey::OptionSpace);
        assert_eq!(
            prefs.shortcuts.get("quickTerminal.toggle").map(String::as_str),
            Some("Opt+Space")
        );

        let map = ShortcutMap::from_prefs_for(&prefs, true);
        assert!(map.has_any_override(true));
        assert!(map.is_customized(ShortcutAction::SplitDown, true));
        assert!(map.is_customized(ShortcutAction::ToggleQuickTerminal, true));

        // 全部恢复默认
        reset_all_shortcuts(&mut prefs);
        assert!(prefs.shortcuts.is_empty());
        assert_eq!(prefs.quick_terminal_hotkey, QuickTerminalHotkey::platform_default());
        assert!(!ShortcutMap::from_prefs_for(&prefs, true).has_any_override(true));
    }

    #[test]
    fn duplicate_custom_shortcuts_disable_later_bindings_deterministically() {
        let mut prefs = TincPrefs::default();
        let shared = "Opt+Cmd+K";
        prefs
            .shortcuts
            .insert(ShortcutAction::NewWindow.id().to_owned(), shared.to_owned());
        prefs
            .shortcuts
            .insert(ShortcutAction::NewTab.id().to_owned(), shared.to_owned());

        let map = ShortcutMap::from_prefs_for(&prefs, true);
        let chord = KeyChord::parse(shared).unwrap();
        // 按动作枚举顺序保留 NewWindow，禁用后接入的同键 NewTab，避免静默歧义。
        assert_eq!(map.chord(ShortcutAction::NewWindow), Some(chord));
        assert_eq!(map.chord(ShortcutAction::NewTab), None);
        assert!(map.label(ShortcutAction::NewTab).is_empty());
        assert_eq!(map.lookup(chord, ShortcutScope::Terminal), Some(ShortcutAction::NewWindow));
    }
}
