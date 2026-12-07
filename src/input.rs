use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};

/// High-level action resulting from a Wayland keyboard press or repeat event.
#[derive(Debug, PartialEq)]
pub enum KeyAction {
    SendBytes(Vec<u8>),
    Copy,
    Paste,
    ScrollLines(isize),
    ScrollPages(isize),
    ScrollTop,
    ScrollBottom,
    ZoomFont(f32),
    ResetFont,
    None,
}

/// Mouse button identity for xterm mouse reporting (`?1000`, `?1002`, `?1003`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

/// Mouse pointer event kind for xterm mouse reporting (`?1000`, `?1002`, `?1003`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEventKind {
    Press(MouseButton),
    Release(MouseButton),
    Motion(Option<MouseButton>),
}

/// Translates a Wayland `KeyEvent` + active `Modifiers` into a terminal action or ANSI byte sequence.
pub fn translate_key(
    event: &KeyEvent,
    modifiers: Modifiers,
    app_cursor_keys: bool,
    is_alt_screen: bool,
    kitty_flags: u8,
    modify_other_keys: u8,
) -> KeyAction {
    // Super/Logo combinations belong to the Wayland compositor (niri).
    if modifiers.logo {
        return KeyAction::None;
    }

    // Built-in clipboard & font zoom shortcuts: Ctrl + Shift + (C / V / + / - / 0)
    if modifiers.ctrl && modifiers.shift && !modifiers.alt {
        match event.keysym {
            Keysym::C | Keysym::c => return KeyAction::Copy,
            Keysym::V | Keysym::v => return KeyAction::Paste,
            Keysym::plus | Keysym::equal => return KeyAction::ZoomFont(1.0),
            Keysym::underscore | Keysym::minus => return KeyAction::ZoomFont(-1.0),
            Keysym::parenright | Keysym::_0 => return KeyAction::ResetFont,
            _ => {}
        }
    }

    // Primary-screen scrollback navigation:
    // - Shift + PageUp/PageDown always scroll on the primary screen.
    // - Shift + Up/Down/Home/End scroll in a plain primary shell, but forward as CSI-modified
    //   keys when a TUI enables Kitty keyboard protocol or modifyOtherKeys on the primary screen.
    if !is_alt_screen && modifiers.shift && !modifiers.ctrl && !modifiers.alt {
        match event.keysym {
            Keysym::Page_Up | Keysym::KP_Page_Up => return KeyAction::ScrollPages(1),
            Keysym::Page_Down | Keysym::KP_Page_Down => return KeyAction::ScrollPages(-1),
            _ => {}
        }
        if kitty_flags == 0 && modify_other_keys == 0 {
            match event.keysym {
                Keysym::Up | Keysym::KP_Up => return KeyAction::ScrollLines(3),
                Keysym::Down | Keysym::KP_Down => return KeyAction::ScrollLines(-3),
                Keysym::Home | Keysym::KP_Home => return KeyAction::ScrollTop,
                Keysym::End | Keysym::KP_End => return KeyAction::ScrollBottom,
                _ => {}
            }
        }
    }

    let xterm_mod = 1
        + (modifiers.shift as u8)
        + ((modifiers.alt as u8) * 2)
        + ((modifiers.ctrl as u8) * 4);
    let kitty_disambiguate = (kitty_flags & 1) != 0;

    let special: Option<Vec<u8>> = match event.keysym {
        Keysym::Return | Keysym::KP_Enter => Some(if xterm_mod > 1 {
            if kitty_disambiguate {
                format!("\x1b[13;{xterm_mod}u").into_bytes()
            } else if modify_other_keys >= 1 {
                format!("\x1b[27;{xterm_mod};13~").into_bytes()
            } else if modifiers.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        } else {
            b"\r".to_vec()
        }),
        Keysym::BackSpace => Some(if xterm_mod > 1 {
            if kitty_disambiguate {
                format!("\x1b[127;{xterm_mod}u").into_bytes()
            } else if modify_other_keys >= 2 {
                format!("\x1b[27;{xterm_mod};127~").into_bytes()
            } else if modifiers.ctrl {
                if modifiers.alt {
                    b"\x1b\x08".to_vec()
                } else {
                    b"\x08".to_vec()
                }
            } else if modifiers.alt {
                b"\x1b\x7f".to_vec()
            } else {
                b"\x7f".to_vec()
            }
        } else {
            b"\x7f".to_vec()
        }),
        Keysym::Tab | Keysym::ISO_Left_Tab => Some(if !modifiers.ctrl && !modifiers.alt {
            if event.keysym == Keysym::ISO_Left_Tab || modifiers.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        } else {
            let tab_mod = if event.keysym == Keysym::ISO_Left_Tab && !modifiers.shift {
                xterm_mod + 1
            } else {
                xterm_mod
            };
            if kitty_disambiguate {
                format!("\x1b[9;{tab_mod}u").into_bytes()
            } else if modify_other_keys >= 1 {
                format!("\x1b[27;{tab_mod};9~").into_bytes()
            } else if event.keysym == Keysym::ISO_Left_Tab {
                b"\x1b[Z".to_vec()
            } else if modifiers.alt {
                b"\x1b\t".to_vec()
            } else {
                b"\t".to_vec()
            }
        }),
        Keysym::Escape => Some(if kitty_disambiguate {
            if xterm_mod > 1 {
                format!("\x1b[27;{xterm_mod}u").into_bytes()
            } else {
                b"\x1b[27u".to_vec()
            }
        } else {
            b"\x1b".to_vec()
        }),
        Keysym::Up | Keysym::KP_Up => Some(cursor_key_seq('A', app_cursor_keys, xterm_mod)),
        Keysym::Down | Keysym::KP_Down => Some(cursor_key_seq('B', app_cursor_keys, xterm_mod)),
        Keysym::Right | Keysym::KP_Right => Some(cursor_key_seq('C', app_cursor_keys, xterm_mod)),
        Keysym::Left | Keysym::KP_Left => Some(cursor_key_seq('D', app_cursor_keys, xterm_mod)),
        Keysym::Home | Keysym::KP_Home => Some(cursor_key_seq('H', app_cursor_keys, xterm_mod)),
        Keysym::End | Keysym::KP_End => Some(cursor_key_seq('F', app_cursor_keys, xterm_mod)),
        Keysym::Insert | Keysym::KP_Insert => Some(tilde_seq(2, xterm_mod)),
        Keysym::Delete | Keysym::KP_Delete => Some(tilde_seq(3, xterm_mod)),
        Keysym::Page_Up | Keysym::KP_Page_Up => Some(tilde_seq(5, xterm_mod)),
        Keysym::Page_Down | Keysym::KP_Page_Down => Some(tilde_seq(6, xterm_mod)),
        Keysym::F1 => Some(ss3_or_csi_func_seq('P', xterm_mod)),
        Keysym::F2 => Some(ss3_or_csi_func_seq('Q', xterm_mod)),
        Keysym::F3 => Some(ss3_or_csi_func_seq('R', xterm_mod)),
        Keysym::F4 => Some(ss3_or_csi_func_seq('S', xterm_mod)),
        Keysym::F5 => Some(tilde_seq(15, xterm_mod)),
        Keysym::F6 => Some(tilde_seq(17, xterm_mod)),
        Keysym::F7 => Some(tilde_seq(18, xterm_mod)),
        Keysym::F8 => Some(tilde_seq(19, xterm_mod)),
        Keysym::F9 => Some(tilde_seq(20, xterm_mod)),
        Keysym::F10 => Some(tilde_seq(21, xterm_mod)),
        Keysym::F11 => Some(tilde_seq(23, xterm_mod)),
        Keysym::F12 => Some(tilde_seq(24, xterm_mod)),
        _ => None,
    };

    if let Some(bytes) = special {
        return KeyAction::SendBytes(bytes);
    }

    // Kitty keyboard protocol disambiguate mode (flag 1): encode Ctrl/Alt-modified printable keys
    // as `CSI <unicode-key-code> ; <modifiers> u`.
    if kitty_disambiguate && (modifiers.ctrl || modifiers.alt) {
        if let Some(cp) = kitty_printable_codepoint(event, modifiers) {
            return KeyAction::SendBytes(format!("\x1b[{cp};{xterm_mod}u").into_bytes());
        }
    }

    // Explicit Ctrl+<key> (and Ctrl+Alt+<key>) keysym handling, including symbols xkbcommon
    // does not map to UTF-8 control bytes and non-Latin keyboard layout fallbacks.
    if modifiers.ctrl {
        let ctrl_byte = ctrl_keysym_byte(event.keysym).or_else(|| {
            if is_non_latin_letter_keysym(event.keysym) {
                evdev_ctrl_fallback(event.raw_code)
            } else {
                None
            }
        });
        if let Some(byte) = ctrl_byte {
            let out = if modifiers.alt {
                vec![0x1b, byte]
            } else {
                vec![byte]
            };
            return KeyAction::SendBytes(out);
        }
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

fn kitty_printable_codepoint(event: &KeyEvent, modifiers: Modifiers) -> Option<u32> {
    let raw = event.keysym.raw();
    if (0x0041..=0x005a).contains(&raw) {
        return Some(raw + 0x20);
    }
    if (0x0020..=0x007e).contains(&raw) || (0x00a0..=0x00ff).contains(&raw) {
        return Some(raw);
    }
    if (0x0100_0000..=0x0110_ffff).contains(&raw) {
        let cp = raw - 0x0100_0000;
        if let Some(ch) = char::from_u32(cp) {
            if !ch.is_control() {
                return Some(cp);
            }
        }
    }
    if modifiers.ctrl && is_non_latin_letter_keysym(event.keysym) {
        if let Some(ctrl_byte) = evdev_ctrl_fallback(event.raw_code) {
            return Some(u32::from(ctrl_byte - 1 + b'a'));
        }
    }
    if let Some(ref text) = event.utf8 {
        let mut chars = text.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if !ch.is_control() {
                return Some(u32::from(ch.to_ascii_lowercase()));
            }
        }
    }
    None
}

fn ctrl_keysym_byte(keysym: Keysym) -> Option<u8> {
    match keysym {
        Keysym::space | Keysym::at | Keysym::_2 => Some(0x00),
        Keysym::bracketleft => Some(0x1b),
        Keysym::backslash => Some(0x1c),
        Keysym::bracketright => Some(0x1d),
        Keysym::asciicircum | Keysym::_6 => Some(0x1e),
        Keysym::slash | Keysym::underscore => Some(0x1f),
        Keysym::question => Some(0x7f),
        _ => {
            let raw = keysym.raw();
            if (0x0061..=0x007a).contains(&raw) {
                Some((raw - 0x0060) as u8)
            } else if (0x0041..=0x005a).contains(&raw) {
                Some((raw - 0x0040) as u8)
            } else {
                None
            }
        }
    }
}

fn is_non_latin_letter_keysym(keysym: Keysym) -> bool {
    let raw = keysym.raw();
    (0x0100..=0x1fff).contains(&raw) || (0x0100_0000..=0x0110_ffff).contains(&raw)
}

/// Fallback mapping from Linux evdev keycode to Ctrl+a..z when a non-Latin layout is active.
fn evdev_ctrl_fallback(raw_code: u32) -> Option<u8> {
    let letter = match raw_code {
        16 => b'q',
        17 => b'w',
        18 => b'e',
        19 => b'r',
        20 => b't',
        21 => b'y',
        22 => b'u',
        23 => b'i',
        24 => b'o',
        25 => b'p',
        30 => b'a',
        31 => b's',
        32 => b'd',
        33 => b'f',
        34 => b'g',
        35 => b'h',
        36 => b'j',
        37 => b'k',
        38 => b'l',
        44 => b'z',
        45 => b'x',
        46 => b'c',
        47 => b'v',
        48 => b'b',
        49 => b'n',
        50 => b'm',
        _ => return None,
    };
    Some(letter - b'a' + 1)
}

#[inline]
fn mouse_modifier_bits(modifiers: Modifiers) -> u8 {
    (if modifiers.shift { 4 } else { 0 })
        | (if modifiers.alt { 8 } else { 0 })
        | (if modifiers.ctrl { 16 } else { 0 })
}

#[inline]
fn mouse_button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

/// Encodes a mouse press, release, or motion event at 0-based grid `(col, row)`.
/// Supports Shift (`+4`), Alt (`+8`), Ctrl (`+16`), motion (`+32`), SGR (`?1006`) and X10/normal encoding.
pub fn encode_mouse_event(
    kind: MouseEventKind,
    col: usize,
    row: usize,
    modifiers: Modifiers,
    sgr: bool,
) -> Vec<u8> {
    let mods = mouse_modifier_bits(modifiers);
    let cx = col.saturating_add(1);
    let cy = row.saturating_add(1);

    if sgr {
        let (code, suffix) = match kind {
            MouseEventKind::Press(btn) => (mouse_button_code(btn) | mods, 'M'),
            MouseEventKind::Release(btn) => (mouse_button_code(btn) | mods, 'm'),
            MouseEventKind::Motion(Some(btn)) => (mouse_button_code(btn) | 32 | mods, 'M'),
            MouseEventKind::Motion(None) => (3 | 32 | mods, 'M'),
        };
        format!("\x1b[<{code};{cx};{cy}{suffix}").into_bytes()
    } else {
        if cx > 223 || cy > 223 {
            return Vec::new();
        }
        let code = match kind {
            MouseEventKind::Press(btn) => mouse_button_code(btn) | mods,
            MouseEventKind::Release(_) => 3 | mods,
            MouseEventKind::Motion(Some(btn)) => mouse_button_code(btn) | 32 | mods,
            MouseEventKind::Motion(None) => 3 | 32 | mods,
        };
        vec![
            0x1b,
            b'[',
            b'M',
            32u8.saturating_add(code),
            32u8.saturating_add(cx as u8),
            32u8.saturating_add(cy as u8),
        ]
    }
}

/// Encodes a mouse wheel tick at 0-based grid `(col, row)` with modifier bits for TUI apps.
pub fn encode_mouse_wheel_with_mods(
    scroll_up: bool,
    col: usize,
    row: usize,
    modifiers: Modifiers,
    sgr_mode: bool,
) -> Vec<u8> {
    let btn: u8 = (if scroll_up { 64 } else { 65 }) | mouse_modifier_bits(modifiers);
    let cx = col.saturating_add(1);
    let cy = row.saturating_add(1);

    if sgr_mode {
        format!("\x1b[<{btn};{cx};{cy}M").into_bytes()
    } else {
        if cx > 223 || cy > 223 {
            return Vec::new();
        }
        vec![
            0x1b,
            b'[',
            b'M',
            32u8.saturating_add(btn),
            32u8.saturating_add(cx as u8),
            32u8.saturating_add(cy as u8),
        ]
    }
}

/// Encodes a mouse wheel tick at 0-based grid `(col, row)` for TUI apps (`?1000h` / `?1006h`).
#[cfg(test)]
pub fn encode_mouse_wheel(scroll_up: bool, col: usize, row: usize, sgr_mode: bool) -> Vec<u8> {
    encode_mouse_wheel_with_mods(scroll_up, col, row, Modifiers::default(), sgr_mode)
}

/// Encodes an Up/Down cursor step for alternate-screen pagers (`less`, `man`) without mouse mode.
pub fn encode_alt_scroll_key(scroll_up: bool, app_cursor_keys: bool) -> &'static [u8] {
    match (scroll_up, app_cursor_keys) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1b[A",
        (false, true) => b"\x1bOB",
        (false, false) => b"\x1b[B",
    }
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

fn ss3_or_csi_func_seq(letter: char, xmod: u8) -> Vec<u8> {
    if xmod > 1 {
        format!("\x1b[1;{xmod}{letter}").into_bytes()
    } else {
        format!("\x1bO{letter}").into_bytes()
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

    fn key(keysym: Keysym) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 0,
            keysym,
            utf8: None,
        }
    }

    fn key_utf8(keysym: Keysym, utf8: &str) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 0,
            keysym,
            utf8: Some(utf8.to_string()),
        }
    }

    #[test]
    fn ctrl_arrows_emit_word_jump_sequences() {
        let ev = key(Keysym::Right);
        let mods = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        assert_eq!(
            translate_key(&ev, mods, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[1;5C".to_vec())
        );
    }

    #[test]
    fn shift_pageup_scrolls_on_primary_but_passes_through_on_alt() {
        let ev = key(Keysym::Page_Up);
        let mods = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(
            translate_key(&ev, mods, false, false, 0, 0),
            KeyAction::ScrollPages(1)
        );
        assert_eq!(
            translate_key(&ev, mods, false, true, 0, 0),
            KeyAction::SendBytes(b"\x1b[5;2~".to_vec())
        );
    }

    #[test]
    fn encodes_sgr_mouse_wheel_events() {
        assert_eq!(encode_mouse_wheel(true, 9, 4, true), b"\x1b[<64;10;5M");
        assert_eq!(encode_mouse_wheel(false, 0, 0, true), b"\x1b[<65;1;1M");

        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };
        // 64 | 4 | 16 = 84
        assert_eq!(
            encode_mouse_wheel_with_mods(true, 2, 3, ctrl_shift, true),
            b"\x1b[<84;3;4M"
        );
    }

    #[test]
    fn encodes_mouse_press_release_drag_and_motion_sgr_and_x10() {
        let none = Modifiers::default();
        let all_mods = Modifiers {
            shift: true,
            alt: true,
            ctrl: true,
            ..Modifiers::default()
        };

        assert_eq!(
            encode_mouse_event(MouseEventKind::Press(MouseButton::Left), 4, 2, none, true),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(
            encode_mouse_event(MouseEventKind::Release(MouseButton::Left), 4, 2, none, true),
            b"\x1b[<0;5;3m"
        );
        assert_eq!(
            encode_mouse_event(
                MouseEventKind::Press(MouseButton::Right),
                0,
                0,
                all_mods,
                true
            ),
            b"\x1b[<30;1;1M" // 2 | 4 | 8 | 16 = 30
        );
        assert_eq!(
            encode_mouse_event(
                MouseEventKind::Motion(Some(MouseButton::Middle)),
                10,
                5,
                none,
                true
            ),
            b"\x1b[<33;11;6M" // 1 | 32 = 33
        );
        assert_eq!(
            encode_mouse_event(MouseEventKind::Motion(None), 1, 1, none, true),
            b"\x1b[<35;2;2M" // 3 | 32 = 35
        );

        // X10 / normal fallback
        assert_eq!(
            encode_mouse_event(MouseEventKind::Press(MouseButton::Left), 0, 0, none, false),
            vec![0x1b, b'[', b'M', 32, 33, 33]
        );
        assert_eq!(
            encode_mouse_event(MouseEventKind::Release(MouseButton::Right), 0, 0, none, false),
            vec![0x1b, b'[', b'M', 35, 33, 33]
        );
        assert_eq!(
            encode_mouse_event(
                MouseEventKind::Motion(Some(MouseButton::Left)),
                0,
                0,
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                false
            ),
            vec![0x1b, b'[', b'M', 32 + 32 + 4, 33, 33]
        );
    }

    #[test]
    fn ctrl_special_symbols_and_ctrl_alt_emit_expected_bytes() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let ctrl_alt = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::default()
        };

        assert_eq!(
            translate_key(&key(Keysym::asciicircum), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1e])
        );
        assert_eq!(
            translate_key(&key(Keysym::_6), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1e])
        );
        assert_eq!(
            translate_key(&key(Keysym::bracketright), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1d])
        );
        assert_eq!(
            translate_key(&key(Keysym::slash), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1f])
        );
        assert_eq!(
            translate_key(&key(Keysym::underscore), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1f])
        );
        assert_eq!(
            translate_key(&key(Keysym::backslash), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1c])
        );
        assert_eq!(
            translate_key(&key(Keysym::space), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x00])
        );
        assert_eq!(
            translate_key(&key(Keysym::at), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x00])
        );
        assert_eq!(
            translate_key(&key(Keysym::a), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x01])
        );
        assert_eq!(
            translate_key(&key(Keysym::c), ctrl_alt, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1b, 0x03])
        );
        assert_eq!(
            translate_key(&key(Keysym::bracketright), ctrl_alt, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1b, 0x1d])
        );

        // Non-Latin layout (Cyrillic keysym on physical 'C' key raw_code 46)
        let cyrillic_c = KeyEvent {
            time: 0,
            raw_code: 46,
            keysym: Keysym::Cyrillic_es,
            utf8: Some("с".to_string()),
        };
        assert_eq!(
            translate_key(&cyrillic_c, ctrl, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x03])
        );
    }

    #[test]
    fn modified_f1_to_f4_and_numpad_navigation_keys() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };

        assert_eq!(
            translate_key(&key(Keysym::F1), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1bOP".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::F1), shift, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[1;2P".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::F2), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[1;5Q".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::F3), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[1;5R".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::F4), shift, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[1;2S".to_vec())
        );

        assert_eq!(
            translate_key(&key(Keysym::KP_Home), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[H".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_End), none, true, false, 0, 0),
            KeyAction::SendBytes(b"\x1bOF".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Page_Up), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[5~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Page_Down), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[6~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Insert), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[2~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Delete), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Up), ctrl, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[1;5A".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Enter), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\r".to_vec())
        );
    }

    #[test]
    fn ctrl_alt_shift_shortcuts_are_not_hijacked_into_clipboard_or_zoom() {
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };
        let ctrl_alt_shift = Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
            ..Modifiers::default()
        };

        // Ctrl+Shift without Alt still triggers clipboard & zoom shortcuts.
        assert_eq!(
            translate_key(&key(Keysym::V), ctrl_shift, false, false, 0, 0),
            KeyAction::Paste
        );
        assert_eq!(
            translate_key(&key(Keysym::C), ctrl_shift, false, false, 0, 0),
            KeyAction::Copy
        );

        // Ctrl+Alt+Shift+V must NOT trigger Paste; it must pass ESC+Ctrl-V to the PTY.
        assert_eq!(
            translate_key(&key(Keysym::V), ctrl_alt_shift, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1b, 0x16])
        );
        assert_eq!(
            translate_key(&key(Keysym::v), ctrl_alt_shift, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1b, 0x16])
        );
        // Ctrl+Alt+Shift+C must NOT trigger Copy; it passes ESC+Ctrl-C.
        assert_eq!(
            translate_key(&key(Keysym::C), ctrl_alt_shift, false, false, 0, 0),
            KeyAction::SendBytes(vec![0x1b, 0x03])
        );
        // Zoom/reset shortcuts must also ignore Alt-modified combos.
        assert_ne!(
            translate_key(&key(Keysym::plus), ctrl_alt_shift, false, false, 0, 0),
            KeyAction::ZoomFont(1.0)
        );
        assert_ne!(
            translate_key(&key(Keysym::underscore), ctrl_alt_shift, false, false, 0, 0),
            KeyAction::ZoomFont(-1.0)
        );
        assert_ne!(
            translate_key(&key(Keysym::parenright), ctrl_alt_shift, false, false, 0, 0),
            KeyAction::ResetFont
        );
    }

    #[test]
    fn x10_mouse_drops_unrepresentable_coords_while_sgr_encodes_them() {
        let none = Modifiers::default();

        // Max representable X10 coords: col=222, row=222 -> cx=223, cy=223 -> byte 255.
        assert_eq!(
            encode_mouse_event(
                MouseEventKind::Press(MouseButton::Left),
                222,
                222,
                none,
                false
            ),
            vec![0x1b, b'[', b'M', 32, 255, 255]
        );
        assert_eq!(
            encode_mouse_wheel_with_mods(true, 222, 222, none, false),
            vec![0x1b, b'[', b'M', 32 + 64, 255, 255]
        );

        // Unrepresentable X10 coords (col >= 223 or row >= 223) must return empty Vec.
        for &(col, row) in &[(223, 0), (0, 223), (223, 223), (300, 250), (usize::MAX, 0)] {
            assert!(
                encode_mouse_event(
                    MouseEventKind::Press(MouseButton::Left),
                    col,
                    row,
                    none,
                    false
                )
                .is_empty(),
                "expected empty X10 press for ({col}, {row})"
            );
            assert!(
                encode_mouse_event(
                    MouseEventKind::Release(MouseButton::Left),
                    col,
                    row,
                    none,
                    false
                )
                .is_empty(),
                "expected empty X10 release for ({col}, {row})"
            );
            assert!(
                encode_mouse_event(
                    MouseEventKind::Motion(Some(MouseButton::Left)),
                    col,
                    row,
                    none,
                    false
                )
                .is_empty(),
                "expected empty X10 motion for ({col}, {row})"
            );
            assert!(
                encode_mouse_wheel_with_mods(true, col, row, none, false).is_empty(),
                "expected empty X10 wheel for ({col}, {row})"
            );
        }

        // SGR mode still encodes coords >= 223 cleanly.
        assert_eq!(
            encode_mouse_event(
                MouseEventKind::Press(MouseButton::Left),
                223,
                223,
                none,
                true
            ),
            b"\x1b[<0;224;224M"
        );
        assert_eq!(
            encode_mouse_wheel_with_mods(false, 300, 250, none, true),
            b"\x1b[<65;301;251M"
        );
    }

    #[test]
    fn shift_tab_emits_backtab_for_iso_left_tab_and_shifted_tab() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };

        assert_eq!(
            translate_key(&key(Keysym::Tab), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\t".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::ISO_Left_Tab), shift, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Tab), shift, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Tab), shift, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::ISO_Left_Tab), shift, false, false, 0, 2),
            KeyAction::SendBytes(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn enter_and_tab_with_modifiers_in_kitty_and_modify_other_keys() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };

        // Unmodified Return / KP_Enter stay `\r` in all modes.
        for (kitty, mok) in [(0, 0), (1, 0), (0, 1), (0, 2)] {
            assert_eq!(
                translate_key(&key(Keysym::Return), none, false, false, kitty, mok),
                KeyAction::SendBytes(b"\r".to_vec())
            );
            assert_eq!(
                translate_key(&key(Keysym::KP_Enter), none, false, false, kitty, mok),
                KeyAction::SendBytes(b"\r".to_vec())
            );
        }

        // Shift+Enter & Ctrl+Enter in Kitty disambiguate mode (`CSI 13;<mod>u`).
        assert_eq!(
            translate_key(&key(Keysym::Return), shift, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::KP_Enter), shift, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Return), ctrl, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[13;5u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Return), alt, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[13;3u".to_vec())
        );
        // Kitty takes precedence when both Kitty and modifyOtherKeys are active.
        assert_eq!(
            translate_key(&key(Keysym::Return), shift, false, false, 1, 2),
            KeyAction::SendBytes(b"\x1b[13;2u".to_vec())
        );

        // Shift+Enter & Ctrl+Enter in modifyOtherKeys >= 1 (`CSI 27;<mod>;13~`).
        assert_eq!(
            translate_key(&key(Keysym::Return), shift, false, false, 0, 1),
            KeyAction::SendBytes(b"\x1b[27;2;13~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Return), ctrl, false, false, 0, 1),
            KeyAction::SendBytes(b"\x1b[27;5;13~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Return), alt, false, false, 0, 2),
            KeyAction::SendBytes(b"\x1b[27;3;13~".to_vec())
        );

        // Tab with Ctrl/Alt/Ctrl+Shift in Kitty & modifyOtherKeys.
        assert_eq!(
            translate_key(&key(Keysym::Tab), ctrl, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[9;5u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Tab), alt, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[9;3u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::ISO_Left_Tab), ctrl_shift, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[9;6u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Tab), ctrl, false, false, 0, 1),
            KeyAction::SendBytes(b"\x1b[27;5;9~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::ISO_Left_Tab), ctrl_shift, false, false, 0, 1),
            KeyAction::SendBytes(b"\x1b[27;6;9~".to_vec())
        );
    }

    #[test]
    fn kitty_csi_u_and_modify_other_keys_escape_backspace_printable_and_shortcuts() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };

        // Escape: Kitty disambiguate encodes CSI 27u / CSI 27;<mod>u; legacy sends 0x1b.
        assert_eq!(
            translate_key(&key(Keysym::Escape), none, false, false, 0, 0),
            KeyAction::SendBytes(b"\x1b".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Escape), none, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[27u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::Escape), ctrl, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[27;5u".to_vec())
        );

        // BackSpace: modified encodes CSI 127;<mod>u in Kitty, CSI 27;<mod>;127~ in mok >= 2.
        assert_eq!(
            translate_key(&key(Keysym::BackSpace), none, false, false, 1, 0),
            KeyAction::SendBytes(b"\x7f".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::BackSpace), ctrl, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[127;5u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::BackSpace), shift, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[127;2u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::BackSpace), ctrl, false, false, 0, 2),
            KeyAction::SendBytes(b"\x1b[27;5;127~".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::BackSpace), ctrl, false, false, 0, 1),
            KeyAction::SendBytes(b"\x08".to_vec())
        );

        // Printable keys with Ctrl/Alt in Kitty disambiguate mode.
        assert_eq!(
            translate_key(&key(Keysym::a), ctrl, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[97;5u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::A), ctrl_shift, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[97;6u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::a), alt, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[97;3u".to_vec())
        );
        assert_eq!(
            translate_key(&key(Keysym::space), ctrl, false, false, 1, 0),
            KeyAction::SendBytes(b"\x1b[32;5u".to_vec())
        );
        // Plain printable keys remain plain UTF-8 text in Kitty disambiguate mode.
        assert_eq!(
            translate_key(&key_utf8(Keysym::a, "a"), none, false, false, 1, 0),
            KeyAction::SendBytes(b"a".to_vec())
        );
        assert_eq!(
            translate_key(&key_utf8(Keysym::A, "A"), shift, false, false, 1, 0),
            KeyAction::SendBytes(b"A".to_vec())
        );

        // Local shortcuts still take priority over Kitty keyboard encoding.
        assert_eq!(
            translate_key(&key(Keysym::C), ctrl_shift, false, false, 1, 0),
            KeyAction::Copy
        );
        assert_eq!(
            translate_key(&key(Keysym::V), ctrl_shift, false, false, 1, 0),
            KeyAction::Paste
        );
        assert_eq!(
            translate_key(&key(Keysym::plus), ctrl_shift, false, false, 1, 0),
            KeyAction::ZoomFont(1.0)
        );
        assert_eq!(
            translate_key(&key(Keysym::underscore), ctrl_shift, false, false, 1, 0),
            KeyAction::ZoomFont(-1.0)
        );
        assert_eq!(
            translate_key(&key(Keysym::parenright), ctrl_shift, false, false, 1, 0),
            KeyAction::ResetFont
        );
    }

    #[test]
    fn primary_screen_shift_arrows_forward_with_kitty_or_mok_and_scroll_in_plain_shell() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };

        // Plain primary shell preserves Shift+Up/Down/Home/End/PageUp/PageDown scrollback.
        assert_eq!(
            translate_key(&key(Keysym::Up), shift, false, false, 0, 0),
            KeyAction::ScrollLines(3)
        );
        assert_eq!(
            translate_key(&key(Keysym::Down), shift, false, false, 0, 0),
            KeyAction::ScrollLines(-3)
        );
        assert_eq!(
            translate_key(&key(Keysym::Home), shift, false, false, 0, 0),
            KeyAction::ScrollTop
        );
        assert_eq!(
            translate_key(&key(Keysym::End), shift, false, false, 0, 0),
            KeyAction::ScrollBottom
        );
        assert_eq!(
            translate_key(&key(Keysym::Page_Up), shift, false, false, 0, 0),
            KeyAction::ScrollPages(1)
        );

        // Primary-screen TUI with Kitty keyboard or modifyOtherKeys receives Shift+Up/Down/Home/End,
        // while Shift+PageUp/PageDown still scroll scrollback.
        for (kitty, mok) in [(1, 0), (0, 1), (0, 2)] {
            assert_eq!(
                translate_key(&key(Keysym::Up), shift, false, false, kitty, mok),
                KeyAction::SendBytes(b"\x1b[1;2A".to_vec())
            );
            assert_eq!(
                translate_key(&key(Keysym::Down), shift, false, false, kitty, mok),
                KeyAction::SendBytes(b"\x1b[1;2B".to_vec())
            );
            assert_eq!(
                translate_key(&key(Keysym::Home), shift, false, false, kitty, mok),
                KeyAction::SendBytes(b"\x1b[1;2H".to_vec())
            );
            assert_eq!(
                translate_key(&key(Keysym::End), shift, false, false, kitty, mok),
                KeyAction::SendBytes(b"\x1b[1;2F".to_vec())
            );
            assert_eq!(
                translate_key(&key(Keysym::Page_Up), shift, false, false, kitty, mok),
                KeyAction::ScrollPages(1)
            );
            assert_eq!(
                translate_key(&key(Keysym::Page_Down), shift, false, false, kitty, mok),
                KeyAction::ScrollPages(-1)
            );
        }
    }
}
