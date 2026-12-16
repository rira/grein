use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::engine_port::{PtyMouseEncoding, PtyMouseMode};

fn xterm_modifier(modifiers: KeyModifiers) -> u8 {
    let mut mask = 0u8;
    if modifiers.contains(KeyModifiers::SHIFT) {
        mask |= 1;
    }
    if modifiers.contains(KeyModifiers::ALT) {
        mask |= 2;
    }
    if modifiers.contains(KeyModifiers::CONTROL) {
        mask |= 4;
    }
    if mask == 0 {
        1
    } else {
        1 + mask
    }
}

fn ctrl_byte(ch: char) -> Option<u8> {
    match ch {
        ' ' | '@' | '2' => Some(0x00),
        'a'..='z' => Some((ch as u8) - b'a' + 1),
        'A'..='Z' => Some((ch as u8) - b'A' + 1),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' | '~' => Some(0x1e),
        '_' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn encode_csi_or_ss3(letter: char, m: u8, application_cursor: bool) -> Vec<u8> {
    if m == 1 {
        if application_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    } else {
        format!("\x1b[1;{m}{letter}").into_bytes()
    }
}

fn encode_tilde(code: u8, m: u8) -> Vec<u8> {
    if m == 1 {
        format!("\x1b[{code}~").into_bytes()
    } else {
        format!("\x1b[{code};{m}~").into_bytes()
    }
}

pub fn encode_key_event(key: KeyEvent, application_cursor: bool) -> Option<Vec<u8>> {
    if key.kind == KeyEventKind::Release {
        return None;
    }

    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let m = xterm_modifier(key.modifiers);

    match key.code {
        KeyCode::Char(c) => {
            if ctrl && alt && !c.is_control() && !c.is_ascii_alphabetic() {
                let mut buf = [0u8; 4];
                Some(c.encode_utf8(&mut buf).as_bytes().to_vec())
            } else if ctrl {
                let b = ctrl_byte(c)?;
                if alt {
                    Some(vec![0x1b, b])
                } else {
                    Some(vec![b])
                }
            } else {
                let mut out = Vec::with_capacity(5);
                if alt && (c.is_ascii() || c.is_control()) {
                    out.push(0x1b);
                }
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                Some(out)
            }
        }
        KeyCode::Enter => Some(if alt { vec![0x1b, b'\r'] } else { vec![b'\r'] }),
        KeyCode::Tab => {
            if shift {
                Some(b"\x1b[Z".to_vec())
            } else if alt {
                Some(b"\x1b\t".to_vec())
            } else {
                Some(b"\t".to_vec())
            }
        }
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Backspace => {
            let b = if ctrl { 0x08 } else { 0x7f };
            Some(if alt { vec![0x1b, b] } else { vec![b] })
        }
        KeyCode::Esc => Some(if alt {
            vec![0x1b, 0x1b]
        } else {
            vec![0x1b]
        }),
        KeyCode::Up => Some(encode_csi_or_ss3('A', m, application_cursor)),
        KeyCode::Down => Some(encode_csi_or_ss3('B', m, application_cursor)),
        KeyCode::Right => Some(encode_csi_or_ss3('C', m, application_cursor)),
        KeyCode::Left => Some(encode_csi_or_ss3('D', m, application_cursor)),
        KeyCode::Home => Some(encode_csi_or_ss3('H', m, application_cursor)),
        KeyCode::End => Some(encode_csi_or_ss3('F', m, application_cursor)),
        KeyCode::Insert => Some(encode_tilde(2, m)),
        KeyCode::Delete => Some(encode_tilde(3, m)),
        KeyCode::PageUp => Some(encode_tilde(5, m)),
        KeyCode::PageDown => Some(encode_tilde(6, m)),
        KeyCode::F(n @ 1..=4) => {
            let letter = match n {
                1 => 'P',
                2 => 'Q',
                3 => 'R',
                4 => 'S',
                _ => unreachable!(),
            };
            Some(encode_csi_or_ss3(letter, m, true))
        }
        KeyCode::F(n @ 5..=12) => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => unreachable!(),
            };
            Some(encode_tilde(code, m))
        }
        _ => None,
    }
}

pub fn encode_paste(text: &str, bracketed_paste: bool) -> Vec<u8> {
    if bracketed_paste {
        let mut sanitized = text.replace("\x1b[201~", "");
        while sanitized.contains("\x1b[201~") {
            sanitized = sanitized.replace("\x1b[201~", "");
        }
        let mut out = Vec::with_capacity(sanitized.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(sanitized.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

fn mouse_button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

fn mouse_modifier_bits(modifiers: KeyModifiers) -> u8 {
    let mut bits = 0u8;
    if modifiers.contains(KeyModifiers::SHIFT) {
        bits |= 4;
    }
    if modifiers.contains(KeyModifiers::ALT) {
        bits |= 8;
    }
    if modifiers.contains(KeyModifiers::CONTROL) {
        bits |= 16;
    }
    bits
}

pub fn encode_mouse_event(
    event: MouseEvent,
    local_col: u16,
    local_row: u16,
    mode: PtyMouseMode,
    encoding: PtyMouseEncoding,
) -> Option<Vec<u8>> {
    if mode == PtyMouseMode::None {
        return None;
    }

    let (base_code, is_release) = match (mode, event.kind) {
        (_, MouseEventKind::Down(button)) => (mouse_button_code(button), false),
        (_, MouseEventKind::ScrollUp) => (64, false),
        (_, MouseEventKind::ScrollDown) => (65, false),
        (
            PtyMouseMode::PressRelease | PtyMouseMode::ButtonMotion | PtyMouseMode::AnyMotion,
            MouseEventKind::Up(button),
        ) => {
            let code = if encoding == PtyMouseEncoding::Sgr {
                mouse_button_code(button)
            } else {
                3
            };
            (code, true)
        }
        (PtyMouseMode::ButtonMotion | PtyMouseMode::AnyMotion, MouseEventKind::Drag(button)) => {
            (mouse_button_code(button) + 32, false)
        }
        (PtyMouseMode::AnyMotion, MouseEventKind::Moved) => (35, false),
        _ => return None,
    };

    let cb = base_code | mouse_modifier_bits(event.modifiers);
    match encoding {
        PtyMouseEncoding::Sgr => {
            let suffix = if is_release { 'm' } else { 'M' };
            let col = u32::from(local_col) + 1;
            let row = u32::from(local_row) + 1;
            Some(format!("\x1b[<{cb};{col};{row}{suffix}").into_bytes())
        }
        PtyMouseEncoding::Default => {
            let cx = u8::try_from(local_col.min(222)).unwrap_or(222) + 33;
            let cy = u8::try_from(local_row.min(222)).unwrap_or(222) + 33;
            Some(vec![0x1b, b'[', b'M', cb.saturating_add(32), cx, cy])
        }
        PtyMouseEncoding::Utf8 => {
            let mut out = Vec::with_capacity(9);
            out.extend_from_slice(b"\x1b[M");
            let mut buf = [0u8; 4];
            for val in [
                u32::from(cb) + 32,
                u32::from(local_col) + 33,
                u32::from(local_row) + 33,
            ] {
                let ch = char::from_u32(val)?;
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
    }
}

#[cfg(test)]
mod tests;
