//! 键盘事件到 PTY 字节的编码逻辑；从 `keyboard.rs` 拆出。

use super::*;

pub(super) fn encode_key(
    event: &KeyEvent,
    m: ModifiersState,
    option_meta: bool,
    shift_enter_newline: bool,
    modes: Modes,
    keyboard: u8,
) -> Option<Vec<u8>> {
    let alt_meta = m.alt_key() && option_meta;
    let mods = Mods {
        shift: m.shift_key(),
        alt: alt_meta,
        ctrl: m.control_key(),
    };
    if shift_enter_newline
        && keyboard == 0
        && mods.shift
        && !mods.ctrl
        && !alt_meta
        && !m.super_key()
        && matches!(&event.logical_key, Key::Named(NamedKey::Enter))
    {
        return Some(b"\x1b[13;2u".to_vec());
    }
    let editing = !modes.has(Modes::ALT_SCREEN) && keyboard == 0;
    if cfg!(target_os = "macos") && m.super_key() {
        return match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) if editing => Some(vec![0x01]),
            Key::Named(NamedKey::ArrowRight) if editing => Some(vec![0x05]),
            Key::Named(NamedKey::Backspace) if editing => Some(vec![0x15]),
            _ => None,
        };
    }
    if alt_meta && !mods.ctrl && editing {
        match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) => return Some(b"\x1bb".to_vec()),
            Key::Named(NamedKey::ArrowRight) => return Some(b"\x1bf".to_vec()),
            Key::Named(NamedKey::Backspace) => return Some(b"\x1b\x7f".to_vec()),
            _ => {}
        }
    }
    let key = match &event.logical_key {
        Key::Named(NamedKey::Process) if mods.ctrl || mods.alt => {
            let c = key_base_char(event, m)?;
            let c = if mods.shift && keyboard == 0 {
                shifted(c)
            } else {
                c
            };
            TermKey::Char(c)
        }
        Key::Named(named) => match named {
            NamedKey::Enter => TermKey::Enter,
            NamedKey::Tab => TermKey::Tab,
            NamedKey::Backspace => TermKey::Backspace,
            NamedKey::Escape => TermKey::Escape,
            NamedKey::ArrowUp => TermKey::Up,
            NamedKey::ArrowDown => TermKey::Down,
            NamedKey::ArrowLeft => TermKey::Left,
            NamedKey::ArrowRight => TermKey::Right,
            NamedKey::Home => TermKey::Home,
            NamedKey::End => TermKey::End,
            NamedKey::PageUp => TermKey::PageUp,
            NamedKey::PageDown => TermKey::PageDown,
            NamedKey::Insert => TermKey::Insert,
            NamedKey::Delete => TermKey::Delete,
            NamedKey::Space if mods.ctrl || mods.alt => TermKey::Char(' '),
            NamedKey::Space => TermKey::Text(" "),
            NamedKey::F1 => TermKey::F(1),
            NamedKey::F2 => TermKey::F(2),
            NamedKey::F3 => TermKey::F(3),
            NamedKey::F4 => TermKey::F(4),
            NamedKey::F5 => TermKey::F(5),
            NamedKey::F6 => TermKey::F(6),
            NamedKey::F7 => TermKey::F(7),
            NamedKey::F8 => TermKey::F(8),
            NamedKey::F9 => TermKey::F(9),
            NamedKey::F10 => TermKey::F(10),
            NamedKey::F11 => TermKey::F(11),
            NamedKey::F12 => TermKey::F(12),
            _ => return None,
        },
        _ if mods.ctrl || mods.alt => {
            let c = key_base_char(event, m)?;
            let c = if mods.shift && keyboard == 0 {
                shifted(c)
            } else {
                c
            };
            TermKey::Char(c)
        }
        _ => {
            let text = event.text.as_deref()?;
            if text.chars().any(char::is_control) {
                return None;
            }
            let mut bytes = Vec::new();
            input::encode(TermKey::Text(text), mods, modes, keyboard, &mut bytes);
            return Some(bytes);
        }
    };
    let mut bytes = Vec::new();
    input::encode(key, mods, modes, keyboard, &mut bytes).then_some(bytes)
}

fn shifted(c: char) -> char {
    match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        '`' => '~',
        _ => c,
    }
}
