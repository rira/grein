use std::io::Write;
use std::os::unix::io::FromRawFd;
use std::sync::Mutex;
use std::time::Duration;

#[cfg(unix)]
static FD_TEST_LOCK: Mutex<()> = Mutex::new(());

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MediaKeyCode,
    ModifierKeyCode, MouseButton, MouseEvent, MouseEventKind,
};
use grein_tui::terminal_decoder::{
    extract_kitty_probe_replies, DecodedInput, TerminalInputDecoder, UnixRawInputReader,
};

fn decode_all(bytes: &[u8]) -> Vec<DecodedInput> {
    let mut decoder = TerminalInputDecoder::new();
    let mut events = decoder.feed(bytes);
    if let Some(ev) = decoder.flush_pending_esc() {
        events.push(ev);
    }
    events
}

fn decode_one_key(bytes: &[u8]) -> KeyEvent {
    let events = decode_all(bytes);
    assert_eq!(
        events.len(),
        1,
        "expected 1 event for {bytes:?}, got {events:?}"
    );
    assert_eq!(events[0].raw_bytes, bytes);
    match events[0].event {
        Event::Key(key) => key,
        ref other => panic!("expected Key event, got {other:?}"),
    }
}

#[test]
fn decodes_modify_other_keys_format_2() {
    let shift_enter = decode_one_key(b"\x1b[27;2;13~");
    assert_eq!(
        shift_enter,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
    );

    let ctrl_enter = decode_one_key(b"\x1b[27;5;13~");
    assert_eq!(
        ctrl_enter,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)
    );

    let ctrl_shift_a = decode_one_key(b"\x1b[27;6;97~");
    assert_eq!(
        ctrl_shift_a,
        KeyEvent::new(
            KeyCode::Char('A'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )
    );

    let shift_a_mok = decode_one_key(b"\x1b[27;2;97~");
    assert_eq!(
        shift_a_mok,
        KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT)
    );

    let shift_tab_mok = decode_one_key(b"\x1b[27;2;9~");
    assert_eq!(
        shift_tab_mok,
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
    );

    let ctrl_shift_tab_mok = decode_one_key(b"\x1b[27;6;9~");
    assert_eq!(
        ctrl_shift_tab_mok,
        KeyEvent::new(
            KeyCode::BackTab,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )
    );

    let alt_tab = decode_one_key(b"\x1b[27;3;9~");
    assert_eq!(alt_tab, KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
}

#[test]
fn decodes_rxvt_shift_and_ctrl_arrows() {
    let cases = [
        (b"\x1b[a".as_slice(), KeyCode::Up, KeyModifiers::SHIFT),
        (b"\x1b[b".as_slice(), KeyCode::Down, KeyModifiers::SHIFT),
        (b"\x1b[c".as_slice(), KeyCode::Right, KeyModifiers::SHIFT),
        (b"\x1b[d".as_slice(), KeyCode::Left, KeyModifiers::SHIFT),
        (b"\x1bOa".as_slice(), KeyCode::Up, KeyModifiers::CONTROL),
        (b"\x1bOb".as_slice(), KeyCode::Down, KeyModifiers::CONTROL),
        (b"\x1bOc".as_slice(), KeyCode::Right, KeyModifiers::CONTROL),
        (b"\x1bOd".as_slice(), KeyCode::Left, KeyModifiers::CONTROL),
    ];
    for (bytes, code, mods) in cases {
        assert_eq!(decode_one_key(bytes), KeyEvent::new(code, mods));
    }
}

#[test]
fn decodes_standard_and_modified_ss3_sequences() {
    let cases = [
        (b"\x1bOA".as_slice(), KeyCode::Up, KeyModifiers::NONE),
        (b"\x1bOB".as_slice(), KeyCode::Down, KeyModifiers::NONE),
        (b"\x1bOC".as_slice(), KeyCode::Right, KeyModifiers::NONE),
        (b"\x1bOD".as_slice(), KeyCode::Left, KeyModifiers::NONE),
        (b"\x1bOH".as_slice(), KeyCode::Home, KeyModifiers::NONE),
        (b"\x1bOF".as_slice(), KeyCode::End, KeyModifiers::NONE),
        (b"\x1bOP".as_slice(), KeyCode::F(1), KeyModifiers::NONE),
        (b"\x1bOQ".as_slice(), KeyCode::F(2), KeyModifiers::NONE),
        (b"\x1bOR".as_slice(), KeyCode::F(3), KeyModifiers::NONE),
        (b"\x1bOS".as_slice(), KeyCode::F(4), KeyModifiers::NONE),
        (b"\x1bO2A".as_slice(), KeyCode::Up, KeyModifiers::SHIFT),
        (b"\x1bO2B".as_slice(), KeyCode::Down, KeyModifiers::SHIFT),
        (b"\x1bO1;2C".as_slice(), KeyCode::Right, KeyModifiers::SHIFT),
        (
            b"\x1bO1;5D".as_slice(),
            KeyCode::Left,
            KeyModifiers::CONTROL,
        ),
    ];
    for (bytes, code, mods) in cases {
        assert_eq!(decode_one_key(bytes), KeyEvent::new(code, mods));
    }
}

#[test]
fn decodes_leading_semicolon_and_standard_csi_keys() {
    let cases = [
        (b"\x1b[;2A".as_slice(), KeyCode::Up, KeyModifiers::SHIFT),
        (b"\x1b[;2B".as_slice(), KeyCode::Down, KeyModifiers::SHIFT),
        (b"\x1b[;2C".as_slice(), KeyCode::Right, KeyModifiers::SHIFT),
        (b"\x1b[;2D".as_slice(), KeyCode::Left, KeyModifiers::SHIFT),
        (b"\x1b[1;2A".as_slice(), KeyCode::Up, KeyModifiers::SHIFT),
        (b"\x1b[2A".as_slice(), KeyCode::Up, KeyModifiers::SHIFT),
        (
            b"\x1b[1;5D".as_slice(),
            KeyCode::Left,
            KeyModifiers::CONTROL,
        ),
        (b"\x1b[H".as_slice(), KeyCode::Home, KeyModifiers::NONE),
        (b"\x1b[F".as_slice(), KeyCode::End, KeyModifiers::NONE),
        (b"\x1b[5~".as_slice(), KeyCode::PageUp, KeyModifiers::NONE),
        (b"\x1b[6~".as_slice(), KeyCode::PageDown, KeyModifiers::NONE),
        (
            b"\x1b[3;2~".as_slice(),
            KeyCode::Delete,
            KeyModifiers::SHIFT,
        ),
        (b"\x1b[2~".as_slice(), KeyCode::Insert, KeyModifiers::NONE),
        (b"\x1b[15~".as_slice(), KeyCode::F(5), KeyModifiers::NONE),
        (
            b"\x1b[24;5~".as_slice(),
            KeyCode::F(12),
            KeyModifiers::CONTROL,
        ),
        (b"\x1b[Z".as_slice(), KeyCode::BackTab, KeyModifiers::SHIFT),
    ];
    for (bytes, code, mods) in cases {
        assert_eq!(decode_one_key(bytes), KeyEvent::new(code, mods));
    }

    let repeat_up = decode_one_key(b"\x1b[1;2:2A");
    assert_eq!(repeat_up.code, KeyCode::Up);
    assert_eq!(repeat_up.modifiers, KeyModifiers::SHIFT);
    assert_eq!(repeat_up.kind, KeyEventKind::Repeat);
}

#[test]
fn decodes_split_packet_esc_streaming_byte_by_byte() {
    let mut decoder = TerminalInputDecoder::new();

    // Feed \x1b[1;2A one byte at a time; must never emit premature Esc
    let seq = b"\x1b[1;2A";
    for &b in &seq[..seq.len() - 1] {
        let out = decoder.feed(&[b]);
        assert!(out.is_empty(), "premature event on byte {b:#x}: {out:?}");
    }
    let out = decoder.feed(&[seq[seq.len() - 1]]);
    assert_eq!(out.len(), 1);
    assert_eq!(
        out[0].event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))
    );
    assert_eq!(out[0].raw_bytes, seq);
    assert!(!decoder.has_pending_esc());

    // Lone ESC stays pending until flush_pending_esc() is called on idle timeout
    assert!(decoder.feed(b"\x1b").is_empty());
    assert!(decoder.has_pending_esc());
    let flushed = decoder.flush_pending_esc().expect("pending Esc must flush");
    assert_eq!(
        flushed.event,
        Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
    );
    assert_eq!(flushed.raw_bytes, b"\x1b");
    assert!(!decoder.has_pending_esc());
    assert!(decoder.flush_pending_esc().is_none());
}

#[test]
fn decodes_kitty_keyboard_protocol_with_press_repeat_release() {
    let press = decode_one_key(b"\x1b[13;2u");
    assert_eq!(press.code, KeyCode::Enter);
    assert_eq!(press.modifiers, KeyModifiers::SHIFT);
    assert_eq!(press.kind, KeyEventKind::Press);

    let repeat = decode_one_key(b"\x1b[97;5:2u");
    assert_eq!(repeat.code, KeyCode::Char('a'));
    assert_eq!(repeat.modifiers, KeyModifiers::CONTROL);
    assert_eq!(repeat.kind, KeyEventKind::Repeat);

    let release = decode_one_key(b"\x1b[97;5:3u");
    assert_eq!(release.code, KeyCode::Char('a'));
    assert_eq!(release.modifiers, KeyModifiers::CONTROL);
    assert_eq!(release.kind, KeyEventKind::Release);

    let kitty_f5 = decode_one_key(b"\x1b[57368;2u");
    assert_eq!(kitty_f5.code, KeyCode::F(5));
    assert_eq!(kitty_f5.modifiers, KeyModifiers::SHIFT);

    let kitty_media = decode_one_key(b"\x1b[57430u");
    assert_eq!(kitty_media.code, KeyCode::Media(MediaKeyCode::PlayPause));

    let kitty_mod = decode_one_key(b"\x1b[57441;2:3u");
    assert_eq!(
        kitty_mod.code,
        KeyCode::Modifier(ModifierKeyCode::LeftShift)
    );
    assert_eq!(kitty_mod.kind, KeyEventKind::Release);

    let shifted_cp = decode_one_key(b"\x1b[97:65;2u");
    assert_eq!(shifted_cp.code, KeyCode::Char('A'));
    assert_eq!(shifted_cp.modifiers, KeyModifiers::SHIFT);
    assert_eq!(shifted_cp.state, KeyEventState::NONE);

    let shift_a_no_alt_key = decode_one_key(b"\x1b[97;2u");
    assert_eq!(shift_a_no_alt_key.code, KeyCode::Char('A'));
    assert_eq!(shift_a_no_alt_key.modifiers, KeyModifiers::SHIFT);

    let kitty_shift_tab = decode_one_key(b"\x1b[9;2u");
    assert_eq!(kitty_shift_tab.code, KeyCode::BackTab);
    assert_eq!(kitty_shift_tab.modifiers, KeyModifiers::SHIFT);

    let kitty_ctrl_shift_tab = decode_one_key(b"\x1b[9;6u");
    assert_eq!(kitty_ctrl_shift_tab.code, KeyCode::BackTab);
    assert_eq!(
        kitty_ctrl_shift_tab.modifiers,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    );

    let kitty_alt_shift_a = decode_one_key(b"\x1b[97:65;4u");
    assert_eq!(kitty_alt_shift_a.code, KeyCode::Char('A'));
    assert_eq!(
        kitty_alt_shift_a.modifiers,
        KeyModifiers::ALT | KeyModifiers::SHIFT
    );

    for (bytes, code) in [
        (b"\x1b[1;2A".as_slice(), KeyCode::Up),
        (b"\x1b[1;2B".as_slice(), KeyCode::Down),
        (b"\x1b[1;2C".as_slice(), KeyCode::Right),
        (b"\x1b[1;2D".as_slice(), KeyCode::Left),
    ] {
        assert_eq!(
            decode_one_key(bytes),
            KeyEvent::new(code, KeyModifiers::SHIFT)
        );
    }
}

#[test]
fn idle_flushes_option_shift_ss3_and_empty_delimited_without_wedging() {
    let cases = [
        (
            b"\x1bO".as_slice(),
            'O',
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (
            b"\x1bP".as_slice(),
            'P',
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (
            b"\x1bX".as_slice(),
            'X',
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (b"\x1b^".as_slice(), '^', KeyModifiers::ALT),
        (b"\x1b_".as_slice(), '_', KeyModifiers::ALT),
    ];

    for (seq, ch, mods) in cases {
        let mut decoder = TerminalInputDecoder::new();
        assert!(
            decoder.feed(seq).is_empty(),
            "must wait for idle on {seq:?}"
        );
        assert!(decoder.has_pending_idle_flush());
        let flushed = decoder.flush_idle().expect("idle flush must emit key");
        assert_eq!(
            flushed.event,
            Event::Key(KeyEvent::new(KeyCode::Char(ch), mods))
        );
        assert_eq!(flushed.raw_bytes, seq);
        assert!(!decoder.has_pending_idle_flush());

        // Subsequent keys must continue decoding cleanly (no wedge)
        let next = decoder.feed(b"k\x1b[1;2A");
        assert_eq!(next.len(), 2);
        assert_eq!(
            next[0].event,
            Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE))
        );
        assert_eq!(
            next[1].event,
            Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))
        );
    }

    // Partial SS3 with params or non-empty DCS must NOT idle-flush prematurely
    let mut partial_ss3 = TerminalInputDecoder::new();
    assert!(partial_ss3.feed(b"\x1bO1").is_empty());
    assert!(!partial_ss3.has_pending_idle_flush());
    assert!(partial_ss3.flush_idle().is_none());
    let done_ss3 = partial_ss3.feed(b";2C");
    assert_eq!(done_ss3.len(), 1);
    assert_eq!(
        done_ss3[0].event,
        Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT))
    );

    let mut partial_dcs = TerminalInputDecoder::new();
    assert!(partial_dcs.feed(b"\x1bP>|tmux").is_empty());
    assert!(!partial_dcs.has_pending_idle_flush());
    assert!(partial_dcs.flush_idle().is_none());
    assert!(partial_dcs.feed(b"\x1b\\").is_empty());
    let after_dcs = partial_dcs.feed(b"z");
    assert_eq!(after_dcs.len(), 1);
    assert_eq!(
        after_dcs[0].event,
        Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE))
    );
}

#[test]
fn decodes_sgr_and_x10_mouse_paste_focus_utf8_and_ctrl_alt() {
    // SGR mouse press & release (1-based -> 0-based)
    let events = decode_all(b"\x1b[<0;12;5M\x1b[<0;12;5m\x1b[<64;3;4M");
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[0].event,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 11,
            row: 4,
            modifiers: KeyModifiers::NONE,
        })
    );
    assert_eq!(events[0].raw_bytes, b"\x1b[<0;12;5M");
    assert_eq!(
        events[1].event,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 11,
            row: 4,
            modifiers: KeyModifiers::NONE,
        })
    );
    assert_eq!(
        events[2].event,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 2,
            row: 3,
            modifiers: KeyModifiers::NONE,
        })
    );

    // X10 mouse with raw bytes
    let x10 = decode_all(&[0x1b, b'[', b'M', 32 + 4, 33 + 10, 33 + 7]);
    assert_eq!(x10.len(), 1);
    assert_eq!(
        x10[0].event,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 7,
            modifiers: KeyModifiers::SHIFT,
        })
    );

    // Bracketed paste split across chunks
    let mut decoder = TerminalInputDecoder::new();
    assert!(decoder.feed(b"\x1b[200~hello ").is_empty());
    assert!(decoder.feed(b"world\x1b[20").is_empty());
    let pasted = decoder.feed(b"1~");
    assert_eq!(pasted.len(), 1);
    assert_eq!(pasted[0].event, Event::Paste("hello world".to_string()));
    assert_eq!(pasted[0].raw_bytes, b"\x1b[200~hello world\x1b[201~");

    // Focus In / Out
    let focus = decode_all(b"\x1b[I\x1b[O");
    assert_eq!(focus[0].event, Event::FocusGained);
    assert_eq!(focus[1].event, Event::FocusLost);

    // UTF-8 multi-byte split + Alt+UTF-8 + Ctrl+char + Alt+char
    let mut utf8_dec = TerminalInputDecoder::new();
    assert!(utf8_dec.feed(&[0xf0, 0x9f]).is_empty());
    let crab = utf8_dec.feed(&[0xa6, 0x80]);
    assert_eq!(
        crab[0].event,
        Event::Key(KeyEvent::new(KeyCode::Char('🦀'), KeyModifiers::NONE))
    );
    assert_eq!(
        decode_one_key("\x1bå".as_bytes()),
        KeyEvent::new(KeyCode::Char('å'), KeyModifiers::ALT)
    );
    assert_eq!(
        decode_one_key(b"\x03"),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
    );
    assert_eq!(
        decode_one_key(b"\x1bx"),
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)
    );
}

#[test]
fn consumes_unknown_csi_da1_osc_dcs_without_wedging() {
    let stream = b"\x1b[?1u\x1b[?62;22c\x1b[>0;276;0c\x1b]11;rgb:0000/0000/0000\x07\x1bP>|tmux 3.5\x1b\\\x1b[1;2A";
    let events = decode_all(stream);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))
    );
    assert_eq!(events[0].raw_bytes, b"\x1b[1;2A");
}

#[test]
fn extracts_kitty_probe_replies_and_preserves_early_keystrokes() {
    let (flags, da1, buffered) = extract_kitty_probe_replies(b"ab\x1b[?1u\x1b[A\x1b[?62;22cxy");
    assert_eq!(flags, Some(1));
    assert!(da1);
    assert_eq!(buffered, b"ab\x1b[Axy");

    let (no_flags, da1_only, buffered2) = extract_kitty_probe_replies(b"\x1b[?1;2c\x1b[1;2B");
    assert_eq!(no_flags, None);
    assert!(da1_only);
    assert_eq!(buffered2, b"\x1b[1;2B");
}

#[cfg(unix)]
#[test]
fn unix_reader_reads_pipe_flushes_lone_esc_and_probes_kitty_without_losing_keys() {
    let _fd_guard = FD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut fds: [libc::c_int; 2] = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (read_fd, write_fd) = (fds[0], fds[1]);
    let mut writer = unsafe { std::fs::File::from_raw_fd(write_fd) };

    let mut probe_out = Vec::new();
    writer.write_all(b"k\x1b[?3u\x1b[?62;22c\x1b[1;2A").unwrap();
    writer.flush().unwrap();

    let probe = UnixRawInputReader::probe_kitty_keyboard_io(read_fd, &mut probe_out, 100).unwrap();
    assert_eq!(probe_out, b"\x1b[?u\x1b[c");
    assert!(probe.supported);
    assert_eq!(probe.flags, Some(3));
    assert_eq!(probe.buffered_bytes, b"k\x1b[1;2A");

    let mut reader = UnixRawInputReader::with_fd(read_fd);
    reader.push_initial_bytes(&probe.buffered_bytes);

    let first = reader
        .read_next(Duration::from_millis(50))
        .unwrap()
        .unwrap();
    assert_eq!(
        first.event,
        Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE))
    );
    let second = reader
        .read_next(Duration::from_millis(50))
        .unwrap()
        .unwrap();
    assert_eq!(
        second.event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))
    );

    // Lone ESC written to pipe flushes after ~25ms idle timeout
    writer.write_all(b"\x1b").unwrap();
    writer.flush().unwrap();
    let esc_ev = reader
        .read_next(Duration::from_millis(100))
        .unwrap()
        .unwrap();
    assert_eq!(
        esc_ev.event,
        Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
    );
    assert_eq!(esc_ev.raw_bytes, b"\x1b");

    // Option+Shift+O/P/X/^/_ idle-flush after ~25ms and leave input unwedged
    for (seq, ch, mods) in [
        (
            b"\x1bO".as_slice(),
            'O',
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (
            b"\x1bP".as_slice(),
            'P',
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (
            b"\x1bX".as_slice(),
            'X',
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ),
        (b"\x1b^".as_slice(), '^', KeyModifiers::ALT),
        (b"\x1b_".as_slice(), '_', KeyModifiers::ALT),
    ] {
        writer.write_all(seq).unwrap();
        writer.flush().unwrap();
        let ev = reader
            .read_next(Duration::from_millis(150))
            .unwrap()
            .unwrap();
        assert_eq!(ev.event, Event::Key(KeyEvent::new(KeyCode::Char(ch), mods)));
        assert_eq!(ev.raw_bytes, seq);
    }

    writer.write_all(b"ok\x1bOA").unwrap();
    writer.flush().unwrap();
    assert_eq!(
        reader
            .read_next(Duration::from_millis(50))
            .unwrap()
            .unwrap()
            .event,
        Event::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE))
    );
    assert_eq!(
        reader
            .read_next(Duration::from_millis(50))
            .unwrap()
            .unwrap()
            .event,
        Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE))
    );
    assert_eq!(
        reader
            .read_next(Duration::from_millis(50))
            .unwrap()
            .unwrap()
            .event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
    );

    unsafe {
        libc::close(read_fd);
    }
}

#[test]
fn decodes_raw_lf_0x0a_as_ctrl_j_and_cr_0x0d_as_enter() {
    assert_eq!(
        decode_one_key(&[0x0a]),
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)
    );
    assert_eq!(
        decode_one_key(&[0x0d]),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    );
    assert_eq!(
        decode_one_key(&[0x1b, 0x0a]),
        KeyEvent::new(
            KeyCode::Char('j'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )
    );
    assert_eq!(
        decode_one_key(&[0x1b, 0x0d]),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)
    );
}

#[test]
fn decodes_ctrl_shifted_uppercase_ascii_and_alt_switcher_sequences() {
    let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;

    for (seq, expected_ch) in [
        (b"\x1b[79;5u".as_slice(), 'O'),
        (b"\x1b[80;5u".as_slice(), 'P'),
        (b"\x1b[27;5;79~".as_slice(), 'O'),
        (b"\x1b[27;5;80~".as_slice(), 'P'),
        (b"\x1b[111;6u".as_slice(), 'O'),
        (b"\x1b[112;6u".as_slice(), 'P'),
    ] {
        assert_eq!(
            decode_one_key(seq),
            KeyEvent::new(KeyCode::Char(expected_ch), ctrl_shift),
            "failed for {seq:?}"
        );
    }

    for (seq, expected_ch) in [
        (b"\x1bo".as_slice(), 'o'),
        (b"\x1bp".as_slice(), 'p'),
        (b"\x1b[111;3u".as_slice(), 'o'),
        (b"\x1b[112;3u".as_slice(), 'p'),
    ] {
        assert_eq!(
            decode_one_key(seq),
            KeyEvent::new(KeyCode::Char(expected_ch), KeyModifiers::ALT),
            "failed for {seq:?}"
        );
    }

    // CapsLock active (bit 64 -> raw mod 69 = 1 + 4(Ctrl) + 64(CapsLock)) must NOT infer Shift
    let caps_kitty = decode_one_key(b"\x1b[79;69u");
    assert_eq!(caps_kitty.code, KeyCode::Char('O'));
    assert_eq!(caps_kitty.modifiers, KeyModifiers::CONTROL);
    assert_eq!(caps_kitty.state, KeyEventState::CAPS_LOCK);

    let caps_mok = decode_one_key(b"\x1b[27;69;79~");
    assert_eq!(caps_mok.code, KeyCode::Char('O'));
    assert_eq!(caps_mok.modifiers, KeyModifiers::CONTROL);
    assert_eq!(caps_mok.state, KeyEventState::CAPS_LOCK);
}

#[test]
fn oversized_bracketed_paste_stays_in_paste_state_until_end_marker_and_preserves_utf8_boundary() {
    const MAX_LEN: usize = 16 * 1024 * 1024;
    let mut decoder = TerminalInputDecoder::new();

    assert!(decoder.feed(b"\x1b[200~").is_empty());

    // Place a 4-byte UTF-8 emoji ('🦀') straddling MAX_LEN so bytes [MAX_LEN - 2 .. MAX_LEN + 2]
    // would be an incomplete UTF-8 prefix if cut mid-sequence.
    let mut payload = vec![b'a'; MAX_LEN - 2];
    payload.extend_from_slice("🦀".as_bytes());
    payload.extend_from_slice(b"EXCESS_WITH_ESC_\x1b[1;2A_AND_KEYS_");
    payload.extend_from_slice(b"\x1b[201~");
    payload.extend_from_slice(b"z\x1b[1;2A");

    let events = decoder.feed(&payload);
    assert_eq!(events.len(), 3, "expected Paste + 'z' + Shift+Up");
    match &events[0].event {
        Event::Paste(text) => {
            assert_eq!(text.len(), MAX_LEN - 2);
            assert!(text.bytes().all(|b| b == b'a'));
        }
        other => panic!("expected Event::Paste, got {other:?}"),
    }
    assert_eq!(
        events[1].event,
        Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE))
    );
    assert_eq!(
        events[2].event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))
    );

    // Also verify when \x1b[201~ itself starts just before MAX_LEN (no truncation).
    let mut exact_decoder = TerminalInputDecoder::new();
    let mut exact = Vec::with_capacity(MAX_LEN + 16);
    exact.extend_from_slice(b"\x1b[200~");
    exact.resize(6 + MAX_LEN - 2, b'b');
    exact.extend_from_slice(b"\x1b[201~k");
    let exact_events = exact_decoder.feed(&exact);
    assert_eq!(exact_events.len(), 2);
    match &exact_events[0].event {
        Event::Paste(text) => {
            assert_eq!(text.len(), MAX_LEN - 2);
            assert!(text.bytes().all(|b| b == b'b'));
        }
        other => panic!("expected Event::Paste, got {other:?}"),
    }
    assert_eq!(
        exact_events[1].event,
        Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE))
    );
}

#[cfg(unix)]
#[test]
fn unix_reader_eof_and_bad_fd_do_not_spin_ok_none() {
    let _fd_guard = FD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut fds: [libc::c_int; 2] = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (read_fd, write_fd) = (fds[0], fds[1]);

    // Write lone ESC then close write end -> first read flushes Esc, subsequent read must NOT return Ok(None)
    let mut writer = unsafe { std::fs::File::from_raw_fd(write_fd) };
    writer.write_all(b"\x1b").unwrap();
    writer.flush().unwrap();
    drop(writer);

    let mut reader = UnixRawInputReader::with_fd(read_fd);
    let flushed = reader
        .read_next(Duration::from_millis(50))
        .expect("flushed ESC before EOF")
        .expect("expected flushed Esc event");
    assert_eq!(
        flushed.event,
        Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
    );

    let after_eof = reader.read_next(Duration::from_millis(25));
    assert!(
        after_eof.is_err(),
        "EOF on stdin must not return Ok(None) in a busy-spin loop: {after_eof:?}"
    );

    // Closed read_fd (POLLNVAL / EBADF) must return Err, never Ok(None)
    unsafe {
        libc::close(read_fd);
    }
    let mut bad_reader = UnixRawInputReader::with_fd(read_fd);
    let bad_res = bad_reader.read_next(Duration::from_millis(25));
    assert!(
        bad_res.is_err(),
        "POLLNVAL/EBADF must return Err, got: {bad_res:?}"
    );
}

#[test]
fn standalone_alt_left_bracket_flushes_on_idle_and_followup_while_preserving_csi() {
    let mut idle_dec = TerminalInputDecoder::new();
    let immediate = idle_dec.feed(b"\x1b[");
    assert!(immediate.is_empty());
    assert!(idle_dec.has_pending_idle_flush());
    let flushed = idle_dec.flush_idle().expect("expected Alt+[ on idle flush");
    assert_eq!(
        flushed.event,
        Event::Key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::ALT))
    );
    assert_eq!(flushed.raw_bytes, b"\x1b[");

    // Alt+[ followed by Enter (\r)
    let mut enter_dec = TerminalInputDecoder::new();
    let evs = enter_dec.feed(b"\x1b[\r");
    assert_eq!(evs.len(), 2, "expected Alt+[ then Enter: {evs:?}");
    assert_eq!(
        evs[0].event,
        Event::Key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::ALT))
    );
    assert_eq!(
        evs[1].event,
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    );

    // Alt+[ followed by Up (\x1b[A)
    let mut esc_dec = TerminalInputDecoder::new();
    let esc_evs = esc_dec.feed(b"\x1b[\x1b[A");
    assert_eq!(esc_evs.len(), 2, "expected Alt+[ then Up: {esc_evs:?}");
    assert_eq!(
        esc_evs[0].event,
        Event::Key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::ALT))
    );
    assert_eq!(
        esc_evs[1].event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
    );

    // Normal CSI Up still decodes intact
    let mut csi_dec = TerminalInputDecoder::new();
    let csi_evs = csi_dec.feed(b"\x1b[A");
    assert_eq!(csi_evs.len(), 1);
    assert_eq!(
        csi_evs[0].event,
        Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
    );
}

#[test]
fn decodes_kitty_u_associated_text_for_option_altgr_and_shifted_keys() {
    // Option / AltGr composed symbols resolve to plain KeyCode::Char with KeyModifiers::NONE
    for (seq, expected) in [
        (b"\x1b[50;3;64u".as_slice(), '@'),
        (b"\x1b[52;3;36u".as_slice(), '$'),
        (b"\x1b[55;3;124u".as_slice(), '|'),
        (b"\x1b[56;4;123u".as_slice(), '{'),
        (b"\x1b[50;7;64u".as_slice(), '@'),
    ] {
        assert_eq!(
            decode_one_key(seq),
            KeyEvent::new(KeyCode::Char(expected), KeyModifiers::NONE),
            "expected composed {expected:?} for {seq:?}"
        );
    }

    // Genuine Alt+x / Alt+. (associated text == uncomposed base char) preserve KeyModifiers::ALT
    assert_eq!(
        decode_one_key(b"\x1b[120;3;120u"),
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)
    );
    assert_eq!(
        decode_one_key(b"\x1b[46;3;46u"),
        KeyEvent::new(KeyCode::Char('.'), KeyModifiers::ALT)
    );

    // Multi-codepoint associated text (`:`-separated) is ignored safely
    assert_eq!(
        decode_one_key(b"\x1b[50;3;64:65u"),
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT)
    );

    // Shifted non-US key without Ctrl/Alt resolves associated text with SHIFT preserved
    assert_eq!(
        decode_one_key(b"\x1b[50;2;34u"),
        KeyEvent::new(KeyCode::Char('"'), KeyModifiers::SHIFT)
    );
}
