//! shortcuts.rs 内联实现块，按模块治理要求拆分到独立子模块。

use super::*;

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
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
