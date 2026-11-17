use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};

/// High-level action resulting from a Wayland keyboard press or repeat event.
#[derive(Debug, PartialEq)]
pub enum KeyAction {
    SendBytes(Vec<u8>),
    ZoomFont(f32),
    ResetFont,
    None,
}

/// Translates a Wayland `KeyEvent` + active `Modifiers` into a terminal action or ANSI byte sequence.
pub fn translate_key(event: &KeyEvent, modifiers: Modifiers, app_cursor_keys: bool) -> KeyAction {
    // Super/Logo combinations belong to the Wayland compositor (niri).
    if modifiers.logo {
        return KeyAction::None;
    }

    // Built-in font zoom shortcuts: Ctrl + Shift + (+ / - / 0)
    if modifiers.ctrl && modifiers.shift {
        match event.keysym {
            Keysym::plus | Keysym::equal => return KeyAction::ZoomFont(1.0),
            Keysym::underscore | Keysym::minus => return KeyAction::ZoomFont(-1.0),
            Keysym::parenright | Keysym::_0 => return KeyAction::ResetFont,
            _ => {}
        }
    }

    let xterm_mod = 1
        + (modifiers.shift as u8)
        + ((modifiers.alt as u8) * 2)
        + ((modifiers.ctrl as u8) * 4);

    let special: Option<Vec<u8>> = match event.keysym {
        Keysym::Return | Keysym::KP_Enter => {
            Some(if modifiers.alt { b"\x1b\r".to_vec() } else { b"\r".to_vec() })
        }
        Keysym::BackSpace => Some(if modifiers.ctrl {
            b"\x08".to_vec()
        } else if modifiers.alt {
            b"\x1b\x7f".to_vec()
        } else {
            b"\x7f".to_vec()
        }),
        Keysym::Tab => Some(b"\t".to_vec()),
        Keysym::ISO_Left_Tab => Some(b"\x1b[Z".to_vec()),
        Keysym::Escape => Some(b"\x1b".to_vec()),
        Keysym::Up => Some(cursor_key_seq('A', app_cursor_keys, xterm_mod)),
        Keysym::Down => Some(cursor_key_seq('B', app_cursor_keys, xterm_mod)),
        Keysym::Right => Some(cursor_key_seq('C', app_cursor_keys, xterm_mod)),
        Keysym::Left => Some(cursor_key_seq('D', app_cursor_keys, xterm_mod)),
        Keysym::Home => Some(cursor_key_seq('H', app_cursor_keys, xterm_mod)),
        Keysym::End => Some(cursor_key_seq('F', app_cursor_keys, xterm_mod)),
        Keysym::Insert => Some(tilde_seq(2, xterm_mod)),
        Keysym::Delete => Some(tilde_seq(3, xterm_mod)),
        Keysym::Page_Up => Some(tilde_seq(5, xterm_mod)),
        Keysym::Page_Down => Some(tilde_seq(6, xterm_mod)),
        Keysym::F1 => Some(b"\x1bOP".to_vec()),
        Keysym::F2 => Some(b"\x1bOQ".to_vec()),
        Keysym::F3 => Some(b"\x1bOR".to_vec()),
        Keysym::F4 => Some(b"\x1bOS".to_vec()),
        Keysym::F5 => Some(tilde_seq(15, xterm_mod)),
        Keysym::F6 => Some(tilde_seq(17, xterm_mod)),
        Keysym::F7 => Some(tilde_seq(18, xterm_mod)),
        Keysym::F8 => Some(tilde_seq(19, xterm_mod)),
        Keysym::F9 => Some(tilde_seq(20, xterm_mod)),
        Keysym::F10 => Some(tilde_seq(21, xterm_mod)),
        Keysym::F11 => Some(tilde_seq(23, xterm_mod)),
        Keysym::F12 => Some(tilde_seq(24, xterm_mod)),
        Keysym::space if modifiers.ctrl => Some(b"\x00".to_vec()),
        _ => None,
    };

    if let Some(bytes) = special {
        return KeyAction::SendBytes(bytes);
    }

    if let Some(ref text) = event.utf8 {
        if !text.is_empty() {
            if modifiers.alt {
                let mut out = Vec::with_capacity(1 + text.len());
                out.push(0x1b);
                out.extend_from_slice(text.as_bytes());
                return KeyAction::SendBytes(out);
            }
            return KeyAction::SendBytes(text.as_bytes().to_vec());
        }
    }

    KeyAction::None
}

fn cursor_key_seq(letter: char, app_cursor: bool, xmod: u8) -> Vec<u8> {
    if xmod > 1 {
        format!("\x1b[1;{xmod}{letter}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

fn tilde_seq(code: u8, xmod: u8) -> Vec<u8> {
    if xmod > 1 {
        format!("\x1b[{code};{xmod}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_arrows_emit_word_jump_sequences() {
        let ev = KeyEvent {
            time: 0,
            raw_code: 0,
            keysym: Keysym::Right,
            utf8: None,
        };
        let mods = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        assert_eq!(
            translate_key(&ev, mods, false),
            KeyAction::SendBytes(b"\x1b[1;5C".to_vec())
        );
    }
}
