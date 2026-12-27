use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MediaKeyCode,
    ModifierKeyCode, MouseButton, MouseEvent, MouseEventKind,
};

const KITTY_FUNCTIONAL_KEYS: [KeyCode; 20] = [
    KeyCode::Esc,
    KeyCode::Enter,
    KeyCode::Tab,
    KeyCode::Backspace,
    KeyCode::Insert,
    KeyCode::Delete,
    KeyCode::Left,
    KeyCode::Right,
    KeyCode::Up,
    KeyCode::Down,
    KeyCode::PageUp,
    KeyCode::PageDown,
    KeyCode::Home,
    KeyCode::End,
    KeyCode::CapsLock,
    KeyCode::ScrollLock,
    KeyCode::NumLock,
    KeyCode::PrintScreen,
    KeyCode::Pause,
    KeyCode::Menu,
];
const KITTY_KEYPAD_KEYS: [KeyCode; 19] = [
    KeyCode::Char('.'),
    KeyCode::Char('/'),
    KeyCode::Char('*'),
    KeyCode::Char('-'),
    KeyCode::Char('+'),
    KeyCode::Enter,
    KeyCode::Char('='),
    KeyCode::Char(','),
    KeyCode::Left,
    KeyCode::Right,
    KeyCode::Up,
    KeyCode::Down,
    KeyCode::PageUp,
    KeyCode::PageDown,
    KeyCode::Home,
    KeyCode::End,
    KeyCode::Insert,
    KeyCode::Delete,
    KeyCode::KeypadBegin,
];
const KITTY_MEDIA_KEYS: [MediaKeyCode; 13] = [
    MediaKeyCode::Play,
    MediaKeyCode::Pause,
    MediaKeyCode::PlayPause,
    MediaKeyCode::Reverse,
    MediaKeyCode::Stop,
    MediaKeyCode::FastForward,
    MediaKeyCode::Rewind,
    MediaKeyCode::TrackNext,
    MediaKeyCode::TrackPrevious,
    MediaKeyCode::Record,
    MediaKeyCode::LowerVolume,
    MediaKeyCode::RaiseVolume,
    MediaKeyCode::MuteVolume,
];
const KITTY_MODIFIER_KEYS: [ModifierKeyCode; 12] = [
    ModifierKeyCode::LeftShift,
    ModifierKeyCode::LeftControl,
    ModifierKeyCode::LeftAlt,
    ModifierKeyCode::LeftSuper,
    ModifierKeyCode::LeftHyper,
    ModifierKeyCode::LeftMeta,
    ModifierKeyCode::RightShift,
    ModifierKeyCode::RightControl,
    ModifierKeyCode::RightAlt,
    ModifierKeyCode::RightSuper,
    ModifierKeyCode::RightHyper,
    ModifierKeyCode::RightMeta,
];

fn decode_xterm_modifier(raw: u32) -> (KeyModifiers, KeyEventState) {
    let mask = raw.saturating_sub(1);
    let mut mods = KeyModifiers::NONE;
    for (bit, flag) in [
        (1, KeyModifiers::SHIFT),
        (2, KeyModifiers::ALT),
        (4, KeyModifiers::CONTROL),
        (8, KeyModifiers::SUPER),
        (16, KeyModifiers::HYPER),
        (32, KeyModifiers::META),
    ] {
        if (mask & bit) != 0 {
            mods |= flag;
        }
    }
    let mut state = KeyEventState::NONE;
    if (mask & 64) != 0 {
        state |= KeyEventState::CAPS_LOCK;
    }
    if (mask & 128) != 0 {
        state |= KeyEventState::NUM_LOCK;
    }
    (mods, state)
}

fn decode_mod_and_kind(part: &str) -> Option<(KeyModifiers, KeyEventState, KeyEventKind)> {
    let mut sub = part.split(':');
    let mod_raw = sub.next().unwrap_or("");
    let mod_val = if mod_raw.is_empty() {
        1
    } else {
        mod_raw.parse::<u32>().ok()?
    };
    let kind = match sub.next() {
        None | Some("") | Some("1") => KeyEventKind::Press,
        Some("2") => KeyEventKind::Repeat,
        Some("3") => KeyEventKind::Release,
        Some(_) => return None,
    };
    if sub.next().is_some() {
        return None;
    }
    let (mods, state) = decode_xterm_modifier(mod_val);
    Some((mods, state, kind))
}

fn decode_csi_modifier_parts(params: &str) -> Option<(KeyModifiers, KeyEventState, KeyEventKind)> {
    if params.is_empty() {
        return Some((KeyModifiers::NONE, KeyEventState::NONE, KeyEventKind::Press));
    }
    let parts: Vec<&str> = params.split(';').collect();
    match parts.as_slice() {
        [m] => decode_mod_and_kind(m),
        // Leading semicolon (`\x1b[;2A`) or explicit `1` (`\x1b[1;2A`).
        [first, m] if first.is_empty() || *first == "1" => decode_mod_and_kind(m),
        _ => None,
    }
}

fn decode_letter_keycode(final_byte: u8) -> Option<KeyCode> {
    Some(match final_byte {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'P' => KeyCode::F(1),
        b'Q' => KeyCode::F(2),
        b'R' => KeyCode::F(3),
        b'S' => KeyCode::F(4),
        _ => return None,
    })
}

pub(super) fn decode_ss3_sequence(params: &[u8], final_byte: u8) -> Option<KeyEvent> {
    let (mods, state, kind) = decode_csi_modifier_parts(std::str::from_utf8(params).ok()?)?;
    let (code, rxvt_mods) = match final_byte {
        b'a' => (KeyCode::Up, KeyModifiers::CONTROL),
        b'b' => (KeyCode::Down, KeyModifiers::CONTROL),
        b'c' => (KeyCode::Right, KeyModifiers::CONTROL),
        b'd' => (KeyCode::Left, KeyModifiers::CONTROL),
        _ => (decode_letter_keycode(final_byte)?, KeyModifiers::NONE),
    };
    Some(KeyEvent {
        code,
        modifiers: mods | rxvt_mods,
        kind,
        state,
    })
}

pub(super) fn decode_csi_sequence(body: &[u8], final_byte: u8) -> Option<Event> {
    let text = std::str::from_utf8(body).ok()?;
    if let Some(sgr_body) = text.strip_prefix('<') {
        return matches!(final_byte, b'M' | b'm')
            .then(|| decode_sgr_mouse(sgr_body, final_byte == b'm').map(Event::Mouse))
            .flatten();
    }
    if text.starts_with(['?', '>', '=']) {
        return None;
    }
    match final_byte {
        b'I' if text.is_empty() => Some(Event::FocusGained),
        b'O' if text.is_empty() => Some(Event::FocusLost),
        b'Z' => {
            let (mods, state, kind) = decode_csi_modifier_parts(text)?;
            Some(Event::Key(KeyEvent {
                code: KeyCode::BackTab,
                modifiers: mods | KeyModifiers::SHIFT,
                kind,
                state,
            }))
        }
        b'a'..=b'd' if text.is_empty() => Some(Event::Key(KeyEvent::new(
            decode_letter_keycode(final_byte.to_ascii_uppercase())?,
            KeyModifiers::SHIFT,
        ))),
        b'A'..=b'D' | b'H' | b'F' | b'P'..=b'S' => {
            let (mods, state, kind) = decode_csi_modifier_parts(text)?;
            Some(Event::Key(KeyEvent {
                code: decode_letter_keycode(final_byte)?,
                modifiers: mods,
                kind,
                state,
            }))
        }
        b'~' => decode_csi_tilde_key(text).map(Event::Key),
        b'u' => decode_kitty_u_key(text).map(Event::Key),
        _ => None,
    }
}

fn infer_ctrl_shifted_ascii(cp: u32, mods: KeyModifiers, state: KeyEventState) -> KeyModifiers {
    if (b'A' as u32..=b'Z' as u32).contains(&cp)
        && mods.contains(KeyModifiers::CONTROL)
        && !state.contains(KeyEventState::CAPS_LOCK)
    {
        mods | KeyModifiers::SHIFT
    } else {
        mods
    }
}

fn decode_csi_tilde_key(params: &str) -> Option<KeyEvent> {
    let parts: Vec<&str> = params.split(';').collect();
    if parts.len() == 3 && parts[0] == "27" {
        let (mods, state, kind) = decode_mod_and_kind(parts[1])?;
        let cp = parts[2].parse::<u32>().ok()?;
        let mods = infer_ctrl_shifted_ascii(cp, mods, state);
        let code = decode_unicode_or_control_codepoint(cp, mods, None)?;
        return Some(KeyEvent {
            code,
            modifiers: mods,
            kind,
            state,
        });
    }
    if parts.len() > 2 {
        return None;
    }
    let key_num = parts.first()?.parse::<u16>().ok()?;
    let (mods, state, kind) = match parts.get(1) {
        Some(m) => decode_mod_and_kind(m)?,
        None => (KeyModifiers::NONE, KeyEventState::NONE, KeyEventKind::Press),
    };
    let code = match key_num {
        1 | 7 => KeyCode::Home,
        2 => KeyCode::Insert,
        3 => KeyCode::Delete,
        4 | 8 => KeyCode::End,
        5 => KeyCode::PageUp,
        6 => KeyCode::PageDown,
        11..=15 => KeyCode::F((key_num - 10) as u8),
        17..=21 => KeyCode::F((key_num - 11) as u8),
        23..=24 => KeyCode::F((key_num - 12) as u8),
        25..=26 => KeyCode::F((key_num - 13) as u8),
        28..=29 => KeyCode::F((key_num - 14) as u8),
        31..=34 => KeyCode::F((key_num - 15) as u8),
        _ => return None,
    };
    Some(KeyEvent {
        code,
        modifiers: mods,
        kind,
        state,
    })
}

fn parse_kitty_associated_char(part: Option<&&str>) -> Option<char> {
    let text = part
        .copied()
        .filter(|s| !s.is_empty() && !s.contains(':'))?;
    let cp = text.parse::<u32>().ok()?;
    char::from_u32(cp).filter(|c| !c.is_control())
}

fn decode_kitty_u_key(params: &str) -> Option<KeyEvent> {
    let parts: Vec<&str> = params.split(';').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut cp_parts = parts[0].split(':');
    let cp = cp_parts.next()?.parse::<u32>().ok()?;
    let shifted_cp = cp_parts
        .next()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<u32>().ok());
    let (mods, mut state, kind) = match parts.get(1) {
        Some(m) => decode_mod_and_kind(m)?,
        None => (KeyModifiers::NONE, KeyEventState::NONE, KeyEventKind::Press),
    };
    let mods = infer_ctrl_shifted_ascii(cp, mods, state);
    let (code, extra_state) = decode_kitty_codepoint(cp, mods, shifted_cp)?;
    state |= extra_state;
    if let Some(text_ch) = parse_kitty_associated_char(parts.get(2)) {
        if !mods.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER) {
            let base_char = match code {
                KeyCode::Char(ch) => Some(ch),
                _ => None,
            };
            if Some(text_ch) != base_char {
                if mods.contains(KeyModifiers::ALT) {
                    return Some(KeyEvent::new_with_kind_and_state(
                        KeyCode::Char(text_ch),
                        KeyModifiers::NONE,
                        kind,
                        state,
                    ));
                }
                if !mods.contains(KeyModifiers::CONTROL) {
                    return Some(KeyEvent::new_with_kind_and_state(
                        KeyCode::Char(text_ch),
                        mods,
                        kind,
                        state,
                    ));
                }
            }
        }
    }
    Some(KeyEvent {
        code,
        modifiers: mods,
        kind,
        state,
    })
}

fn decode_unicode_or_control_codepoint(
    cp: u32,
    mods: KeyModifiers,
    shifted_cp: Option<u32>,
) -> Option<KeyCode> {
    match cp {
        9 => Some(if mods.contains(KeyModifiers::SHIFT) {
            KeyCode::BackTab
        } else {
            KeyCode::Tab
        }),
        13 => Some(KeyCode::Enter),
        27 => Some(KeyCode::Esc),
        8 | 127 => Some(KeyCode::Backspace),
        _ => {
            if mods.contains(KeyModifiers::SHIFT) {
                if let Some(sc) = shifted_cp {
                    return char::from_u32(sc).map(KeyCode::Char);
                }
                let ch = char::from_u32(cp)?;
                if ch.is_lowercase() {
                    let mut upper = ch.to_uppercase();
                    if let (Some(u), None) = (upper.next(), upper.next()) {
                        return Some(KeyCode::Char(u));
                    }
                }
                return Some(KeyCode::Char(ch));
            }
            char::from_u32(cp).map(KeyCode::Char)
        }
    }
}

fn decode_kitty_codepoint(
    cp: u32,
    mods: KeyModifiers,
    shifted_cp: Option<u32>,
) -> Option<(KeyCode, KeyEventState)> {
    let mut state = KeyEventState::NONE;
    let code = match cp {
        57344..=57363 => KITTY_FUNCTIONAL_KEYS[(cp - 57344) as usize],
        57364..=57398 => KeyCode::F((cp - 57363) as u8),
        57399..=57408 => {
            state |= KeyEventState::KEYPAD;
            KeyCode::Char(char::from_u32(b'0' as u32 + (cp - 57399))?)
        }
        57409..=57427 => {
            state |= KeyEventState::KEYPAD;
            KITTY_KEYPAD_KEYS[(cp - 57409) as usize]
        }
        57428..=57440 => KeyCode::Media(KITTY_MEDIA_KEYS[(cp - 57428) as usize]),
        57441..=57452 => KeyCode::Modifier(KITTY_MODIFIER_KEYS[(cp - 57441) as usize]),
        57453 => KeyCode::Modifier(ModifierKeyCode::IsoLevel3Shift),
        57454 => KeyCode::Modifier(ModifierKeyCode::IsoLevel5Shift),
        _ => decode_unicode_or_control_codepoint(cp, mods, shifted_cp)?,
    };
    Some((code, state))
}

fn decode_sgr_mouse(body: &str, is_release: bool) -> Option<MouseEvent> {
    let mut parts = body.split(';');
    let cb = parts.next()?.parse::<u16>().ok()? as u8;
    let column = parts.next()?.parse::<u16>().ok()?.saturating_sub(1);
    let row = parts.next()?.parse::<u16>().ok()?.saturating_sub(1);
    if parts.next().is_some() {
        return None;
    }
    Some(MouseEvent {
        kind: decode_mouse_kind(cb, is_release),
        column,
        row,
        modifiers: decode_mouse_modifiers(cb),
    })
}

pub(super) fn decode_mouse_modifiers(cb: u8) -> KeyModifiers {
    let mut mods = KeyModifiers::NONE;
    if (cb & 4) != 0 {
        mods |= KeyModifiers::SHIFT;
    }
    if (cb & 8) != 0 {
        mods |= KeyModifiers::ALT;
    }
    if (cb & 16) != 0 {
        mods |= KeyModifiers::CONTROL;
    }
    mods
}

pub(super) fn decode_mouse_kind(cb: u8, sgr_release: bool) -> MouseEventKind {
    let button = match cb & 3 {
        0 => MouseButton::Left,
        1 => MouseButton::Middle,
        _ => MouseButton::Right,
    };
    if (cb & 64) != 0 {
        return match cb & 3 {
            0 => MouseEventKind::ScrollUp,
            1 => MouseEventKind::ScrollDown,
            2 => MouseEventKind::ScrollLeft,
            _ => MouseEventKind::ScrollRight,
        };
    }
    if (cb & 32) != 0 {
        return match cb & 3 {
            0 => MouseEventKind::Drag(MouseButton::Left),
            1 => MouseEventKind::Drag(MouseButton::Middle),
            2 => MouseEventKind::Drag(MouseButton::Right),
            _ => MouseEventKind::Moved,
        };
    }
    if sgr_release || (cb & 3) == 3 {
        MouseEventKind::Up(button)
    } else {
        MouseEventKind::Down(button)
    }
}
