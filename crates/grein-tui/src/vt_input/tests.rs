use super::*;
use crossterm::event::{KeyCode, KeyEventKind, KeyEventState, KeyModifiers};

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn encodes_printable_ctrl_alt_and_basic_keys() {
    assert_eq!(
        encode_key_event(key(KeyCode::Char('a'), KeyModifiers::NONE), false),
        Some(b"a".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('Å'), KeyModifiers::SHIFT), false),
        Some("Å".as_bytes().to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
        Some(vec![0x03])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('C'), KeyModifiers::CONTROL), false),
        Some(vec![0x03])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('x'), KeyModifiers::ALT), false),
        Some(b"\x1bx".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('.'), KeyModifiers::ALT), false),
        Some(b"\x1b.".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('#'), KeyModifiers::ALT), false),
        Some(b"\x1b#".to_vec())
    );
    for ch in ['£', '€', 'µ', 'å', 'ä', 'ö', 'ø', 'æ'] {
        assert_eq!(
            encode_key_event(key(KeyCode::Char(ch), KeyModifiers::ALT), false),
            Some(ch.to_string().into_bytes()),
            "Alt+{ch:?} should emit raw UTF-8 without ESC"
        );
    }
    assert_eq!(
        encode_key_event(key(KeyCode::Enter, KeyModifiers::NONE), false),
        Some(b"\r".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Tab, KeyModifiers::NONE), false),
        Some(b"\t".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::BackTab, KeyModifiers::SHIFT), false),
        Some(b"\x1b[Z".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Tab, KeyModifiers::SHIFT), false),
        Some(b"\x1b[Z".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Backspace, KeyModifiers::NONE), false),
        Some(vec![0x7f])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Backspace, KeyModifiers::ALT), false),
        Some(b"\x1b\x7f".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Esc, KeyModifiers::NONE), false),
        Some(b"\x1b".to_vec())
    );
}

#[test]
fn encodes_arrows_cursor_modes_and_xterm_modifiers() {
    assert_eq!(
        encode_key_event(key(KeyCode::Up, KeyModifiers::NONE), false),
        Some(b"\x1b[A".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Down, KeyModifiers::NONE), false),
        Some(b"\x1b[B".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Right, KeyModifiers::NONE), false),
        Some(b"\x1b[C".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Left, KeyModifiers::NONE), false),
        Some(b"\x1b[D".to_vec())
    );

    assert_eq!(
        encode_key_event(key(KeyCode::Up, KeyModifiers::NONE), true),
        Some(b"\x1bOA".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Down, KeyModifiers::NONE), true),
        Some(b"\x1bOB".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Right, KeyModifiers::NONE), true),
        Some(b"\x1bOC".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Left, KeyModifiers::NONE), true),
        Some(b"\x1bOD".to_vec())
    );

    assert_eq!(
        encode_key_event(key(KeyCode::Up, KeyModifiers::CONTROL), false),
        Some(b"\x1b[1;5A".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Up, KeyModifiers::CONTROL), true),
        Some(b"\x1b[1;5A".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Down, KeyModifiers::SHIFT), false),
        Some(b"\x1b[1;2B".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Left, KeyModifiers::ALT), false),
        Some(b"\x1b[1;3D".to_vec())
    );
    assert_eq!(
        encode_key_event(
            key(KeyCode::Right, KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            false
        ),
        Some(b"\x1b[1;6C".to_vec())
    );
}

#[test]
fn encodes_navigation_function_keys_and_ignores_release() {
    assert_eq!(
        encode_key_event(key(KeyCode::Home, KeyModifiers::NONE), false),
        Some(b"\x1b[H".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Home, KeyModifiers::NONE), true),
        Some(b"\x1bOH".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::End, KeyModifiers::NONE), false),
        Some(b"\x1b[F".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::End, KeyModifiers::NONE), true),
        Some(b"\x1bOF".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Insert, KeyModifiers::NONE), false),
        Some(b"\x1b[2~".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Delete, KeyModifiers::NONE), false),
        Some(b"\x1b[3~".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::PageUp, KeyModifiers::NONE), false),
        Some(b"\x1b[5~".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::PageDown, KeyModifiers::NONE), false),
        Some(b"\x1b[6~".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Delete, KeyModifiers::CONTROL), false),
        Some(b"\x1b[3;5~".to_vec())
    );

    let f_expected = [
        (1, b"\x1bOP".as_slice()),
        (2, b"\x1bOQ".as_slice()),
        (3, b"\x1bOR".as_slice()),
        (4, b"\x1bOS".as_slice()),
        (5, b"\x1b[15~".as_slice()),
        (6, b"\x1b[17~".as_slice()),
        (7, b"\x1b[18~".as_slice()),
        (8, b"\x1b[19~".as_slice()),
        (9, b"\x1b[20~".as_slice()),
        (10, b"\x1b[21~".as_slice()),
        (11, b"\x1b[23~".as_slice()),
        (12, b"\x1b[24~".as_slice()),
    ];
    for (n, expected) in f_expected {
        assert_eq!(
            encode_key_event(key(KeyCode::F(n), KeyModifiers::NONE), false),
            Some(expected.to_vec()),
            "F{n}"
        );
    }
    assert_eq!(
        encode_key_event(key(KeyCode::F(1), KeyModifiers::CONTROL), false),
        Some(b"\x1b[1;5P".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::F(12), KeyModifiers::SHIFT), false),
        Some(b"\x1b[24;2~".to_vec())
    );

    let release = KeyEvent {
        code: KeyCode::Char('a'),
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Release,
        state: KeyEventState::NONE,
    };
    assert_eq!(encode_key_event(release, false), None);
}

#[test]
fn encodes_bracketed_and_raw_paste() {
    assert_eq!(encode_paste("echo hi", false), b"echo hi");
    assert_eq!(encode_paste("a\nb", false), b"a\rb");
    assert_eq!(encode_paste("a\r\nb\nc", false), b"a\rb\rc");
    assert_eq!(
        encode_paste("echo hi\nls", true),
        b"\x1b[200~echo hi\nls\x1b[201~"
    );
    assert_eq!(
        encode_paste("safe\x1b[201~injected\x1b[201~end", true),
        b"\x1b[200~safeinjectedend\x1b[201~"
    );
}

#[test]
fn encodes_swedish_altgr_characters_as_utf8() {
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    let altgr_shift = altgr | KeyModifiers::SHIFT;
    for ch in ['@', '£', '$', '{', '}', '[', ']', '\\', '|', '~', '€', 'µ'] {
        let expected = Some(ch.to_string().into_bytes());
        assert_eq!(
            encode_key_event(key(KeyCode::Char(ch), altgr), false),
            expected,
            "AltGr char {ch:?}"
        );
        assert_eq!(
            encode_key_event(key(KeyCode::Char(ch), altgr_shift), false),
            expected,
            "AltGr+Shift char {ch:?}"
        );
    }
}

#[test]
fn encodes_ctrl_punctuation_ctrl_alt_alpha_alt_specials_and_edge_cases() {
    let ctrl_punct = [
        (' ', 0x00),
        ('@', 0x00),
        ('2', 0x00),
        ('[', 0x1b),
        ('3', 0x1b),
        ('\\', 0x1c),
        ('4', 0x1c),
        (']', 0x1d),
        ('5', 0x1d),
        ('^', 0x1e),
        ('6', 0x1e),
        ('~', 0x1e),
        ('_', 0x1f),
        ('/', 0x1f),
        ('7', 0x1f),
        ('?', 0x7f),
        ('8', 0x7f),
    ];
    for (ch, byte) in ctrl_punct {
        assert_eq!(
            encode_key_event(key(KeyCode::Char(ch), KeyModifiers::CONTROL), false),
            Some(vec![byte]),
            "Ctrl+{ch:?}"
        );
    }
    assert_eq!(
        encode_key_event(key(KeyCode::Char('{'), KeyModifiers::CONTROL), false),
        None
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('€'), KeyModifiers::CONTROL), false),
        None
    );

    let ctrl_alt = KeyModifiers::CONTROL | KeyModifiers::ALT;
    assert_eq!(
        encode_key_event(key(KeyCode::Char('a'), ctrl_alt), false),
        Some(vec![0x1b, 0x01])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('Z'), ctrl_alt), false),
        Some(vec![0x1b, 0x1a])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Char('\x03'), ctrl_alt), false),
        None
    );

    assert_eq!(
        encode_key_event(key(KeyCode::Enter, KeyModifiers::ALT), false),
        Some(vec![0x1b, b'\r'])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Tab, KeyModifiers::ALT), false),
        Some(b"\x1b\t".to_vec())
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Esc, KeyModifiers::ALT), false),
        Some(vec![0x1b, 0x1b])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Backspace, KeyModifiers::CONTROL), false),
        Some(vec![0x08])
    );
    assert_eq!(
        encode_key_event(key(KeyCode::Backspace, ctrl_alt), false),
        Some(vec![0x1b, 0x08])
    );

    assert_eq!(
        encode_key_event(key(KeyCode::F(13), KeyModifiers::NONE), false),
        None
    );
    assert_eq!(
        encode_key_event(key(KeyCode::F(24), KeyModifiers::NONE), false),
        None
    );
    assert_eq!(
        encode_key_event(key(KeyCode::CapsLock, KeyModifiers::NONE), false),
        None
    );

    let repeat = KeyEvent {
        code: KeyCode::Up,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Repeat,
        state: KeyEventState::NONE,
    };
    assert_eq!(encode_key_event(repeat, false), Some(b"\x1b[A".to_vec()));
    let repeat_altgr = KeyEvent {
        code: KeyCode::Char('{'),
        modifiers: ctrl_alt,
        kind: KeyEventKind::Repeat,
        state: KeyEventState::NONE,
    };
    assert_eq!(encode_key_event(repeat_altgr, false), Some(b"{".to_vec()));
}

fn mouse(kind: MouseEventKind, modifiers: KeyModifiers) -> MouseEvent {
    MouseEvent {
        kind,
        column: 99,
        row: 88,
        modifiers,
    }
}

#[test]
fn encodes_sgr_mouse_press_release_drag_wheel_moved_and_modifiers() {
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Down(MouseButton::Left), KeyModifiers::NONE),
            0,
            0,
            PtyMouseMode::Press,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<0;1;1M".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(
                MouseEventKind::Down(MouseButton::Middle),
                KeyModifiers::NONE
            ),
            9,
            4,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<1;10;5M".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Down(MouseButton::Right), KeyModifiers::NONE),
            299,
            249,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<2;300;250M".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Up(MouseButton::Right), KeyModifiers::SHIFT),
            5,
            6,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<6;6;7m".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(
                MouseEventKind::Drag(MouseButton::Left),
                KeyModifiers::SHIFT | KeyModifiers::ALT
            ),
            10,
            20,
            PtyMouseMode::ButtonMotion,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<44;11;21M".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(
                MouseEventKind::Moved,
                KeyModifiers::ALT | KeyModifiers::CONTROL
            ),
            2,
            3,
            PtyMouseMode::AnyMotion,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<59;3;4M".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::ScrollUp, KeyModifiers::CONTROL),
            1,
            2,
            PtyMouseMode::Press,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<80;2;3M".to_vec())
    );
    assert_eq!(
        encode_mouse_event(
            mouse(
                MouseEventKind::ScrollDown,
                KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL
            ),
            1,
            2,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Sgr,
        ),
        Some(b"\x1b[<93;2;3M".to_vec())
    );
}

#[test]
fn encodes_x10_default_and_utf8_mouse_encodings() {
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Down(MouseButton::Left), KeyModifiers::NONE),
            0,
            0,
            PtyMouseMode::Press,
            PtyMouseEncoding::Default,
        ),
        Some(vec![0x1b, b'[', b'M', 32, 33, 33])
    );
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Up(MouseButton::Right), KeyModifiers::NONE),
            5,
            6,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Default,
        ),
        Some(vec![0x1b, b'[', b'M', 35, 38, 39])
    );
    assert_eq!(
        encode_mouse_event(
            mouse(
                MouseEventKind::Down(MouseButton::Middle),
                KeyModifiers::NONE
            ),
            222,
            300,
            PtyMouseMode::Press,
            PtyMouseEncoding::Default,
        ),
        Some(vec![0x1b, b'[', b'M', 33, 255, 255])
    );

    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Up(MouseButton::Left), KeyModifiers::NONE),
            0,
            0,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Utf8,
        ),
        Some(vec![0x1b, b'[', b'M', 35, 33, 33])
    );
    let mut expected_utf8 = b"\x1b[M ".to_vec();
    expected_utf8.extend_from_slice('\u{0085}'.encode_utf8(&mut [0; 4]).as_bytes());
    expected_utf8.extend_from_slice('\u{00e9}'.encode_utf8(&mut [0; 4]).as_bytes());
    assert_eq!(
        encode_mouse_event(
            mouse(MouseEventKind::Down(MouseButton::Left), KeyModifiers::NONE),
            100,
            200,
            PtyMouseMode::Press,
            PtyMouseEncoding::Utf8,
        ),
        Some(expected_utf8)
    );
}

#[test]
fn filters_mouse_events_by_protocol_mode() {
    let down = mouse(MouseEventKind::Down(MouseButton::Left), KeyModifiers::NONE);
    let up = mouse(MouseEventKind::Up(MouseButton::Left), KeyModifiers::NONE);
    let drag = mouse(MouseEventKind::Drag(MouseButton::Left), KeyModifiers::NONE);
    let moved = mouse(MouseEventKind::Moved, KeyModifiers::NONE);
    let wheel_up = mouse(MouseEventKind::ScrollUp, KeyModifiers::NONE);
    let wheel_down = mouse(MouseEventKind::ScrollDown, KeyModifiers::NONE);
    let wheel_left = mouse(MouseEventKind::ScrollLeft, KeyModifiers::NONE);

    for ev in [down, up, drag, moved, wheel_up, wheel_down, wheel_left] {
        assert_eq!(
            encode_mouse_event(ev, 0, 0, PtyMouseMode::None, PtyMouseEncoding::Sgr),
            None
        );
    }

    assert!(encode_mouse_event(down, 0, 0, PtyMouseMode::Press, PtyMouseEncoding::Sgr).is_some());
    assert!(
        encode_mouse_event(wheel_up, 0, 0, PtyMouseMode::Press, PtyMouseEncoding::Sgr).is_some()
    );
    assert!(
        encode_mouse_event(wheel_down, 0, 0, PtyMouseMode::Press, PtyMouseEncoding::Sgr).is_some()
    );
    assert_eq!(
        encode_mouse_event(up, 0, 0, PtyMouseMode::Press, PtyMouseEncoding::Sgr),
        None
    );
    assert_eq!(
        encode_mouse_event(drag, 0, 0, PtyMouseMode::Press, PtyMouseEncoding::Sgr),
        None
    );
    assert_eq!(
        encode_mouse_event(moved, 0, 0, PtyMouseMode::Press, PtyMouseEncoding::Sgr),
        None
    );

    assert!(
        encode_mouse_event(up, 0, 0, PtyMouseMode::PressRelease, PtyMouseEncoding::Sgr).is_some()
    );
    assert_eq!(
        encode_mouse_event(
            drag,
            0,
            0,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Sgr
        ),
        None
    );
    assert_eq!(
        encode_mouse_event(
            moved,
            0,
            0,
            PtyMouseMode::PressRelease,
            PtyMouseEncoding::Sgr
        ),
        None
    );

    assert!(encode_mouse_event(
        drag,
        0,
        0,
        PtyMouseMode::ButtonMotion,
        PtyMouseEncoding::Sgr
    )
    .is_some());
    assert_eq!(
        encode_mouse_event(
            moved,
            0,
            0,
            PtyMouseMode::ButtonMotion,
            PtyMouseEncoding::Sgr
        ),
        None
    );

    assert!(
        encode_mouse_event(moved, 0, 0, PtyMouseMode::AnyMotion, PtyMouseEncoding::Sgr).is_some()
    );
    assert_eq!(
        encode_mouse_event(
            wheel_left,
            0,
            0,
            PtyMouseMode::AnyMotion,
            PtyMouseEncoding::Sgr
        ),
        None
    );
}
