use std::path::Path;

use super::reader::{process_pty_bytes, DA1_REPLY, DA2_REPLY, OSC10_FG_REPLY, OSC11_BG_REPLY};
use super::scanner::{parse_osc7_cwd, ScannerEvent, TerminalScanner, MAX_OSC_PAYLOAD_BYTES};
use super::state::{fit_row_to_cols, map_vt100_color, PtyState};
#[cfg(unix)]
use super::unix::{build_pty_command, open_pty_pair, resolve_shell, SCRUBBED_TERMINAL_ENV_VARS};
use super::*;

#[test]
fn test_scanner_handles_split_and_back_to_back_queries() {
    let mut scanner = TerminalScanner::default();
    let stream = b"abc\x1b[6n\x1b[5n\x1b[38;2;1;2;3m\x1b[?6n\x1b[c\x1b[0c\x1b[>c\x1b[>0c\x1b]10;?\x07\x1b]11;?\x1b\\";
    let mut detected = Vec::new();
    for &byte in stream {
        if let Some(event) = scanner.feed_byte(byte) {
            detected.push(event);
        }
    }
    assert_eq!(
        detected,
        vec![
            ScannerEvent::CursorPosition,
            ScannerEvent::DeviceStatus,
            ScannerEvent::DecCursorPosition,
            ScannerEvent::PrimaryDeviceAttributes,
            ScannerEvent::PrimaryDeviceAttributes,
            ScannerEvent::SecondaryDeviceAttributes,
            ScannerEvent::SecondaryDeviceAttributes,
            ScannerEvent::OscForegroundColorQuery,
            ScannerEvent::OscBackgroundColorQuery,
        ]
    );
}

#[test]
fn test_scanner_ignores_non_zero_da_and_malformed_sequences() {
    let mut scanner = TerminalScanner::default();
    let stream = b"\x1b[1c\x1b[>1c\x1b[?c\x1b[?5n\x1b]10;rgb:11/22/33\x07\x1b]7;http://localhost/tmp\x07\x1b]7;file://localhost\x07\x1b[5n";
    let mut detected = Vec::new();
    for &byte in stream {
        if let Some(event) = scanner.feed_byte(byte) {
            detected.push(event);
        }
    }
    assert_eq!(detected, vec![ScannerEvent::DeviceStatus]);
}

#[test]
fn test_scanner_recovers_from_interrupted_escape_and_osc_sequences() {
    let mut scanner = TerminalScanner::default();
    let stream = b"\x1b[6\x1b[5n\x1b]7;file:///unterminated\x1b[>0c\x1b]7;file:///tmp/next\x1b\\";
    let mut detected = Vec::new();
    for &byte in stream {
        if let Some(event) = scanner.feed_byte(byte) {
            detected.push(event);
        }
    }
    assert_eq!(
        detected,
        vec![
            ScannerEvent::DeviceStatus,
            ScannerEvent::SecondaryDeviceAttributes,
            ScannerEvent::OscCwd("/tmp/next".to_string()),
        ]
    );
}

#[test]
fn test_scanner_bounds_oversized_osc_payload_and_recovers() {
    let mut scanner = TerminalScanner::default();
    let mut stream = b"\x1b]7;file:///".to_vec();
    stream.resize(stream.len() + MAX_OSC_PAYLOAD_BYTES + 256, b'a');
    stream.extend_from_slice(b"\x07\x1b]7;file:///tmp/recovered\x07\x1b[c");

    let mut detected = Vec::new();
    for &byte in &stream {
        if let Some(event) = scanner.feed_byte(byte) {
            detected.push(event);
        }
    }
    assert_eq!(scanner.osc_buf.len(), 0);
    assert!(!scanner.osc_overflow);
    assert_eq!(
        detected,
        vec![
            ScannerEvent::OscCwd("/tmp/recovered".to_string()),
            ScannerEvent::PrimaryDeviceAttributes,
        ]
    );
}

#[test]
fn test_parse_osc7_cwd_variants() {
    assert_eq!(
        parse_osc7_cwd(b"file://localhost/tmp/my%20dir"),
        Some("/tmp/my dir".to_string())
    );
    assert_eq!(
        parse_osc7_cwd(b"file:///tmp/plain%2Bpath"),
        Some("/tmp/plain+path".to_string())
    );
    assert_eq!(
        parse_osc7_cwd(b"file://devbox.local/tmp/plus+kept/caf%C3%A9"),
        Some("/tmp/plus+kept/café".to_string())
    );
    assert_eq!(parse_osc7_cwd(b"file:///tmp/bad%FFutf8"), None);
    assert_eq!(parse_osc7_cwd(b"file:///tmp/nul%00byte"), None);
    assert_eq!(parse_osc7_cwd(b"file://localhost"), None);
    assert_eq!(parse_osc7_cwd(b"https://localhost/tmp"), None);
}

#[test]
fn test_pty_snapshot_serde_defaults_new_fields() {
    let json = r#"{
        "rows": 24,
        "cols": 80,
        "cells": [],
        "cursor_row": 0,
        "cursor_col": 0,
        "hide_cursor": false,
        "application_cursor": false,
        "bracketed_paste": false,
        "alternate_screen": false,
        "exited": false,
        "exit_code": null
    }"#;
    let snap: PtyScreenSnapshot = serde_json::from_str(json).expect("deserialize legacy snapshot");
    assert_eq!(snap.scrollback_offset, 0);
    assert_eq!(snap.cwd, None);
    assert!(snap.row_wrapped.is_empty());
    assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::None);
    assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Default);
}

#[test]
fn test_fit_row_to_cols_handles_padding_and_split_wide_char() {
    let row = vec![
        PtyCell {
            contents: "📦".to_string(),
            ..PtyCell::default()
        },
        PtyCell {
            is_wide_continuation: true,
            ..PtyCell::default()
        },
        PtyCell {
            contents: "A".to_string(),
            ..PtyCell::default()
        },
    ];

    let wider = fit_row_to_cols(&row, 5);
    assert_eq!(wider.len(), 5);
    assert_eq!(wider[0].contents, "📦");
    assert_eq!(wider[2].contents, "A");
    assert_eq!(wider[4], PtyCell::default());

    let split_wide = fit_row_to_cols(&row, 1);
    assert_eq!(split_wide.len(), 1);
    assert_eq!(split_wide[0].contents, "");
}

#[test]
fn test_process_pty_bytes_split_chunks_and_scrollback_edge_cases() {
    let mut scanner = TerminalScanner::default();
    let mut state = PtyState::new(4, 10);
    let mut responses = Vec::new();

    // Split probe sequences across single-byte boundaries
    let probe_stream =
        b"\x1b[2;3H\x1b[6n\x1b[?6n\x1b[c\x1b[>0c\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]7;file:///tmp/a%20b\x1b\\";
    for chunk in probe_stream.chunks(2) {
        process_pty_bytes(chunk, &mut scanner, &mut state, &mut responses);
    }
    assert_eq!(
        responses,
        vec![
            b"\x1b[2;3R".to_vec(),
            b"\x1b[?2;3R".to_vec(),
            DA1_REPLY.to_vec(),
            DA2_REPLY.to_vec(),
            OSC10_FG_REPLY.to_vec(),
            OSC11_BG_REPLY.to_vec(),
        ]
    );
    assert_eq!(state.current_cwd.as_deref(), Some("/tmp/a b"));

    // Wrap-scroll + LF-scroll + CSI S scrollback capture
    process_pty_bytes(b"\x1b[1;1H", &mut scanner, &mut state, &mut responses);
    for i in 1..=8 {
        let line = format!("L{i:02}\n");
        process_pty_bytes(line.as_bytes(), &mut scanner, &mut state, &mut responses);
    }
    assert!(state.scrollback.len() >= 5);

    // Pin viewport while new line scrolls in
    assert_eq!(state.clamp_scrollback_offset(3), 3);
    let pinned_first = state.scrollback[state.scrollback.len() - 3].0[0]
        .contents
        .clone();
    process_pty_bytes(b"NEW\n", &mut scanner, &mut state, &mut responses);
    assert_eq!(state.scrollback_offset, 4);
    assert_eq!(
        state.scrollback[state.scrollback.len() - state.scrollback_offset].0[0].contents,
        pinned_first
    );

    // Scroll region active (DECSTBM) does not push into scrollback
    let before_region = state.scrollback.len();
    process_pty_bytes(
        b"\x1b[2;3r\x1b[3;1HA\nB\nC\n\x1b[r",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.scrollback.len(), before_region);

    // Alternate screen forces offset to 0 without erasing saved scrollback
    process_pty_bytes(
        b"\x1b[?1049hALT\n\n\n\n\n",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.scrollback_offset, 0);
    assert_eq!(state.clamp_scrollback_offset(5), 0);
    assert_eq!(state.scrollback.len(), before_region);
    process_pty_bytes(b"\x1b[?1049l", &mut scanner, &mut state, &mut responses);
    assert_eq!(state.clamp_scrollback_offset(5), 5);

    // Line wrap + CSI S scroll into scrollback cleanly
    let before_wrap_and_su = state.scrollback.len();
    process_pty_bytes(
        b"\x1b[4;1H1234567890WRAP",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.scrollback.len(), before_wrap_and_su + 1);
    process_pty_bytes(b"\x1b[2S", &mut scanner, &mut state, &mut responses);
    assert_eq!(state.scrollback.len(), before_wrap_and_su + 3);

    // Full reset clears scrollback
    process_pty_bytes(b"\x1bc", &mut scanner, &mut state, &mut responses);
    assert!(state.scrollback.is_empty());
    assert_eq!(state.scrollback_offset, 0);
}

#[test]
fn test_map_vt100_color_variants() {
    assert_eq!(map_vt100_color(vt100::Color::Default), PtyColor::Default);
    assert_eq!(
        map_vt100_color(vt100::Color::Idx(196)),
        PtyColor::Indexed(196)
    );
    assert_eq!(
        map_vt100_color(vt100::Color::Rgb(10, 20, 30)),
        PtyColor::Rgb(10, 20, 30)
    );
}

#[cfg(unix)]
#[test]
fn test_resolve_shell_prefers_non_empty_override() {
    assert_eq!(resolve_shell(Some("/bin/sh")), "/bin/sh");
    assert!(!resolve_shell(Some("   ")).is_empty());
    assert!(!resolve_shell(None).is_empty());
}

#[cfg(unix)]
#[test]
fn test_build_pty_command_scrubs_outer_terminal_env_and_sets_term() {
    use std::collections::HashMap;
    use std::ffi::OsStr;

    let cmd = build_pty_command("/bin/sh", Path::new("/tmp"), &[("GREIN_THREAD_ID", "t1")]);
    let envs: HashMap<&OsStr, Option<&OsStr>> = cmd.get_envs().collect();

    assert_eq!(
        envs.get(OsStr::new("TERM")),
        Some(&Some(OsStr::new("xterm-256color")))
    );
    assert_eq!(
        envs.get(OsStr::new("COLORTERM")),
        Some(&Some(OsStr::new("truecolor")))
    );
    assert_eq!(envs.get(OsStr::new("GREIN")), Some(&Some(OsStr::new("1"))));
    assert_eq!(
        envs.get(OsStr::new("GREIN_THREAD_ID")),
        Some(&Some(OsStr::new("t1")))
    );
    for &var in SCRUBBED_TERMINAL_ENV_VARS {
        assert_eq!(
            envs.get(OsStr::new(var)),
            Some(&None),
            "expected {var} to be marked removed via env_remove"
        );
    }
    assert!(!envs.contains_key(OsStr::new("PATH")));
    assert!(!envs.contains_key(OsStr::new("HOME")));
    assert!(!envs.contains_key(OsStr::new("STARSHIP_CONFIG")));
}

#[test]
fn test_scanner_intermediate_ignore_dcs_overflow_and_utf8_recovery() {
    let mut scanner = TerminalScanner::default();

    assert!(scanner.executes_c0());
    assert!(scanner.will_print_byte(b'A'));
    assert!(!scanner.will_print_byte(0x0a));

    // EscIntermediate: ESC ( B then abort via CAN/SUB and ESC restart
    let esc_inter = b"\x1b(B\x1b(\x00 \x18\x1b(\x1a\x1b(\x1b[5n";
    let mut events = Vec::new();
    for &b in esc_inter {
        if let Some(ev) = scanner.feed_byte(b) {
            events.push(ev);
        }
    }
    assert_eq!(events, vec![ScannerEvent::DeviceStatus]);

    // CsiIntermediate -> ground / CsiIgnore -> ground, plus CAN/SUB and ':' subparam
    let csi_cases = b"\x1b[1 p\x1b[ 1?m\x1b[ \x18\x1b[ \x1b[5n\x1b[4:3m\x1b[5:1n\x1b[1?5n\x1b[1?\x80\x1b[1?\x18\x1b[1?\x1a\x1b[1?\x1b[6n";
    events.clear();
    for &b in csi_cases {
        if let Some(ev) = scanner.feed_byte(b) {
            events.push(ev);
        }
    }
    assert_eq!(
        events,
        vec![ScannerEvent::DeviceStatus, ScannerEvent::CursorPosition]
    );

    // >16 CSI param overflow sets csi_ignore and drops result
    let overflow_csi = b"\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17n\x1b[5n";
    events.clear();
    for &b in overflow_csi {
        if let Some(ev) = scanner.feed_byte(b) {
            events.push(ev);
        }
    }
    assert_eq!(events, vec![ScannerEvent::DeviceStatus]);

    // DcsString + DcsEsc + C1 ST + CAN/SUB + OscEsc non-ST
    let dcs_osc = b"\x1bPqdata\x1b\\\x1bXpm\x9c\x1b^abc\x18\x1b_xyz\x1a\x1bPq\x1b[5n\x1b]7;file:///tmp\x18\x1b]7;file:///tmp\x1b[6n";
    events.clear();
    for &b in dcs_osc {
        if let Some(ev) = scanner.feed_byte(b) {
            events.push(ev);
        }
    }
    assert_eq!(
        events,
        vec![ScannerEvent::DeviceStatus, ScannerEvent::CursorPosition]
    );

    // Multi-byte UTF-8 and invalid continuation recovery
    assert_eq!(scanner.feed_byte(0xc3), None);
    assert!(scanner.will_print_byte(0xa9));
    assert_eq!(scanner.feed_byte(0xa9), None);

    assert_eq!(scanner.feed_byte(0xe2), None);
    assert!(!scanner.will_print_byte(0x82));
    assert_eq!(scanner.feed_byte(0x82), None);
    assert!(scanner.will_print_byte(0xac));
    assert_eq!(scanner.feed_byte(0xac), None);

    // Interrupted 4-byte sequence followed by ASCII and ESC
    assert_eq!(scanner.feed_byte(0xf0), None);
    assert!(scanner.will_print_byte(b'X'));
    assert_eq!(scanner.feed_byte(b'X'), None);
    assert_eq!(scanner.feed_byte(0x1b), None);
    assert_eq!(scanner.feed_byte(b'c'), Some(ScannerEvent::Reset));

    // Interrupted 2-byte UTF-8 sequence followed immediately by ESC must re-dispatch ESC in Ground
    assert_eq!(scanner.feed_byte(0xc3), None);
    assert_eq!(scanner.feed_byte(0x1b), None);
    assert_eq!(scanner.feed_byte(b'c'), Some(ScannerEvent::Reset));

    // Invalid hex nibble in OSC 7 percent-encoding stays literal
    assert_eq!(
        parse_osc7_cwd(b"file:///tmp/100%ZZok%"),
        Some("/tmp/100%ZZok%".to_string())
    );
}

#[test]
fn test_pty_state_resize_clamping_eviction_and_cols_one_wrap() {
    let mut state = PtyState::new(10, 20);
    state.vt.set_scroll_region(3, 8);
    assert!(state.vt.scroll_region_active());

    // Invalid region (top >= bottom) resets scroll region
    state.vt.set_scroll_region(5, 3);
    assert!(!state.vt.scroll_region_active());

    // Bottom=0 means max_row; resizing shrinks scroll_bottom and resets scroll_top when inverted or collapsed (<=)
    state.vt.set_scroll_region(4, 0);
    assert!(state.vt.scroll_region_active());
    state.resize(6, 20);
    assert!(state.vt.scroll_region_active());
    state.resize(4, 20);
    assert!(
        !state.vt.scroll_region_active(),
        "scroll region collapsing to scroll_bottom == scroll_top must reset"
    );
    state.vt.set_scroll_region(4, 0);
    state.resize(2, 20);
    assert!(!state.vt.scroll_region_active());

    // Eviction past 1000 scrollback rows
    for i in 0..1050usize {
        state.push_scrollback_row(
            vec![PtyCell {
                contents: i.to_string(),
                ..PtyCell::default()
            }],
            i % 2 == 0,
        );
    }
    assert_eq!(state.scrollback.len(), 1000);
    assert_eq!(state.scrollback.front().expect("front").0[0].contents, "50");
    assert_eq!(state.scrollback.back().expect("back").0[0].contents, "1049");

    // Minimum 2x2 clamping + cols == 2 wrap scroll and cols == 4 / cols == 3 wide-char wrap
    let mut scanner = TerminalScanner::default();
    let mut min_clamped = PtyState::new(1, 1);
    assert_eq!(min_clamped.vt.screen().size(), (2, 2));
    let mut responses = Vec::new();
    process_pty_bytes(
        b"abcd\xf0\x9f\x93\xa6\r\n",
        &mut scanner,
        &mut min_clamped,
        &mut responses,
    );

    let mut narrow = PtyState::new(3, 2);
    process_pty_bytes(
        b"\x1b[3;1Habcdefgh",
        &mut scanner,
        &mut narrow,
        &mut responses,
    );
    assert_eq!(narrow.scrollback.len(), 3);

    let mut four_col = PtyState::new(3, 4);
    process_pty_bytes(
        b"\x1b[3;1H123\xf0\x9f\x93\xa6",
        &mut scanner,
        &mut four_col,
        &mut responses,
    );
    assert_eq!(four_col.scrollback.len(), 1);

    let mut three_col = PtyState::new(3, 3);
    process_pty_bytes(
        b"\x1b[3;1H12\xf0\x9f\x93\xa6",
        &mut scanner,
        &mut three_col,
        &mut responses,
    );
    assert!(three_col.scrollback.is_empty());
    process_pty_bytes(b"XY", &mut scanner, &mut three_col, &mut responses);
    assert_eq!(three_col.scrollback.len(), 1);
}

#[test]
fn test_snapshot_tracks_row_wrapped_and_mouse_protocol() {
    let mut scanner = TerminalScanner::default();
    let mut state = PtyState::new(3, 5);
    let mut responses = Vec::new();

    process_pty_bytes(
        b"12345abcde\r\n67890fghij",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.scrollback.len(), 1);
    let live_snap = state.snapshot();
    assert_eq!(live_snap.row_wrapped, vec![false, true, false]);
    assert_eq!(live_snap.mouse_protocol_mode, crate::PtyMouseMode::None);
    assert_eq!(
        live_snap.mouse_protocol_encoding,
        crate::PtyMouseEncoding::Default
    );

    assert_eq!(state.clamp_scrollback_offset(1), 1);
    let scrolled_snap = state.snapshot();
    assert_eq!(scrolled_snap.row_wrapped, vec![true, false, true]);
    assert_eq!(scrolled_snap.cells.len(), scrolled_snap.row_wrapped.len());

    process_pty_bytes(b"\x1b[?1000h", &mut scanner, &mut state, &mut responses);
    let snap = state.snapshot();
    assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::PressRelease);
    assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Default);

    process_pty_bytes(
        b"\x1b[?1002h\x1b[?1005h",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    let snap = state.snapshot();
    assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::ButtonMotion);
    assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Utf8);

    process_pty_bytes(
        b"\x1b[?1003h\x1b[?1006h",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    let snap = state.snapshot();
    assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::AnyMotion);
    assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Sgr);

    process_pty_bytes(
        b"\x1b[?9h\x1b[?1006l",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    let snap = state.snapshot();
    assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::Press);
    assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Default);

    process_pty_bytes(b"\x1b[?9l", &mut scanner, &mut state, &mut responses);
    let snap = state.snapshot();
    assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::None);
    assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Default);
}

#[cfg(unix)]
#[test]
fn test_open_pty_pair_clears_ixon_flow_control() {
    let (_master, slave) = open_pty_pair(24, 80).expect("open pty pair");
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `slave` is a live owned PTY slave FD and `termios.as_mut_ptr()` points to writable
    // properly aligned storage for `tcgetattr`.
    let rc = unsafe { libc::tcgetattr(slave.as_raw_fd(), termios.as_mut_ptr()) };
    assert_eq!(
        rc,
        0,
        "tcgetattr on slave PTY fd failed: {}",
        io::Error::last_os_error()
    );
    // SAFETY: `tcgetattr` returned 0 above, so `termios` is fully initialized.
    let termios = unsafe { termios.assume_init() };
    assert_eq!(
        termios.c_iflag & libc::IXON,
        0,
        "expected IXON software flow control to be disabled on child PTY"
    );
}

#[test]
fn test_csi_compat_homebrew_progress_overwrite_and_no_duplicate_scrollback() {
    let mut scanner = TerminalScanner::default();
    let mut state = PtyState::new(8, 40);
    let mut responses = Vec::new();

    // Push initial lines so cursor reaches the bottom of the screen.
    let mut stream = b"hdr1\r\nhdr2\r\nhdr3\r\nhdr4\r\nhdr5\r\n".to_vec();
    for tick in 1..=10 {
        if tick > 1 {
            stream.extend_from_slice(b"\x1b[4F\x1b[J");
        }
        stream.extend_from_slice(
            format!("Downloading {tick:02}%\r\n  file-a {tick}\r\n  file-b {tick}\r\n  file-c {tick}\r\n")
                .as_bytes(),
        );
    }

    process_pty_bytes(&stream, &mut scanner, &mut state, &mut responses);

    let contents = state.vt.screen().contents();
    assert!(
        contents.contains("Downloading 10%"),
        "expected final tick on screen: {contents:?}"
    );
    assert!(
        !contents.contains("Downloading 01%") && !contents.contains("Downloading 09%"),
        "old progress frames should be overwritten in place: {contents:?}"
    );
    assert_eq!(
        state.scrollback.len(),
        2,
        "repeated CSI 4 F redraws must not push duplicate frames to scrollback (got {})",
        state.scrollback.len()
    );
    let sb_text: String = state
        .scrollback
        .iter()
        .map(|(row, _)| row.iter().map(|c| c.contents.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !sb_text.contains("Downloading"),
        "progress ticks leaked into scrollback: {sb_text:?}"
    );
}

#[test]
fn test_csi_compat_pending_wrap_on_cpl_and_cuu() {
    let mut scanner = TerminalScanner::default();
    let mut state = PtyState::new(6, 10);
    let mut responses = Vec::new();

    // Line 0, Line 1, then Line 2 fills all 10 columns (pos.col == cols == 10).
    process_pty_bytes(
        b"Line0\r\nLine1\r\n0123456789",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.vt.screen().cursor_position(), (2, 10));

    // CSI 2 F must clear pending-wrap via CR and move up 2 rows to (0, 0).
    process_pty_bytes(b"\x1b[2FNEW", &mut scanner, &mut state, &mut responses);
    let row0: String = (0..5)
        .map(|c| state.vt.screen().cell(0, c).unwrap().contents())
        .collect();
    assert_eq!(row0, "NEWe0");
    assert!(state.scrollback.is_empty());

    // Fill row 2 to col == cols again and test CSI 1 A clearing pending-wrap.
    process_pty_bytes(
        b"\r\n\r\nabcdefghij\x1b[1AZ",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.vt.screen().cell(1, 9).unwrap().contents(), "Z");
}

#[test]
fn test_csi_compat_save_restore_hvp_hpa_hpr_vpr_altscreen_and_clear_scrollback() {
    let mut scanner = TerminalScanner::default();
    let mut state = PtyState::new(6, 20);
    let mut responses = Vec::new();

    // CSI s / CSI u
    process_pty_bytes(
        b"\x1b[2;3H\x1b[s\x1b[5;1HBOTTOM\x1b[uZ",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.vt.screen().cell(1, 2).unwrap().contents(), "Z");

    // CSI ?1048h / ?1048l
    process_pty_bytes(
        b"\x1b[3;4H\x1b[?1048h\x1b[1;1HQ\x1b[?1048lW",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.vt.screen().cell(2, 3).unwrap().contents(), "W");

    // Resize smaller after saving cursor, then CSI u / ESC 8 must clamp safely without panicking.
    process_pty_bytes(
        b"\x1b[6;18H\x1b[s",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    state.resize(3, 8);
    process_pty_bytes(b"\x1b[uA\x1b8B", &mut scanner, &mut state, &mut responses);
    let (r, c) = state.vt.screen().cursor_position();
    assert!(
        r < 3 && c <= 8,
        "cursor out of bounds after restore: ({r}, {c})"
    );

    // Reset back to 6x20 for remaining checks
    state.resize(6, 20);
    process_pty_bytes(b"\x1bc", &mut scanner, &mut state, &mut responses);

    // CSI f, CSI `, CSI a, CSI e, CSI E
    process_pty_bytes(
        b"\x1b[3;4fA\x1b[fB\x1b[7`C\x1b[2aD\x1b[2eE\x1b[1EF",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.vt.screen().cell(2, 3).unwrap().contents(), "A");
    assert_eq!(state.vt.screen().cell(0, 0).unwrap().contents(), "B");
    assert_eq!(state.vt.screen().cell(0, 6).unwrap().contents(), "C");
    assert_eq!(state.vt.screen().cell(0, 9).unwrap().contents(), "D");
    assert_eq!(state.vt.screen().cell(2, 10).unwrap().contents(), "E");
    assert_eq!(state.vt.screen().cell(3, 0).unwrap().contents(), "F");

    // CSI E at bottom row must not push spurious scrollback
    let sb_before_cnl = state.scrollback.len();
    process_pty_bytes(
        b"\x1b[6;5H\x1b[2EG",
        &mut scanner,
        &mut state,
        &mut responses,
    );
    assert_eq!(state.scrollback.len(), sb_before_cnl);
    assert_eq!(state.vt.screen().cell(5, 0).unwrap().contents(), "G");

    // CSI ?1047h / ?1047l
    process_pty_bytes(b"\x1b[?1047hALT", &mut scanner, &mut state, &mut responses);
    assert!(state.vt.screen().alternate_screen());
    assert!(state.vt.screen().contents().contains("ALT"));
    process_pty_bytes(b"\x1b[?1047l", &mut scanner, &mut state, &mut responses);
    assert!(!state.vt.screen().alternate_screen());
    assert_eq!(state.vt.screen().cell(5, 0).unwrap().contents(), "G");

    // Push lines into scrollback, then CSI 3 J clears scrollback & resets offset without clearing screen.
    for i in 0..10 {
        process_pty_bytes(
            format!("row{i}\r\n").as_bytes(),
            &mut scanner,
            &mut state,
            &mut responses,
        );
    }
    assert!(!state.scrollback.is_empty());
    state.clamp_scrollback_offset(2);
    assert_eq!(state.scrollback_offset, 2);
    process_pty_bytes(b"\x1b[3J", &mut scanner, &mut state, &mut responses);
    assert!(state.scrollback.is_empty());
    assert_eq!(state.scrollback_offset, 0);
    assert!(state.vt.screen().contents().contains("row9"));
}

#[test]
fn test_sync_output_2026_batches_updates_and_expires_after_timeout() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::reader::{process_pty_batch_with_sync, SyncOutputState};

    let mut scanner = TerminalScanner::default();
    let mut state = PtyState::new(4, 20);
    let mut sync = SyncOutputState::default();
    let updates = Arc::new(AtomicUsize::new(0));
    let on_update: Arc<dyn Fn() + Send + Sync> = {
        let updates = Arc::clone(&updates);
        Arc::new(move || {
            updates.fetch_add(1, Ordering::SeqCst);
        })
    };

    let t0 = Instant::now();
    let mut responses = Vec::new();

    // Start sync output without closing: screen updates, on_update deferred.
    process_pty_batch_with_sync(
        b"\x1b[?2026hFrame1",
        &mut scanner,
        &mut state,
        &mut sync,
        &mut responses,
        &on_update,
        t0,
    );
    assert!(state.vt.screen().contents().contains("Frame1"));
    assert_eq!(updates.load(Ordering::SeqCst), 0);

    // End sync output: flushes on_update.
    process_pty_batch_with_sync(
        b"-done\x1b[?2026l",
        &mut scanner,
        &mut state,
        &mut sync,
        &mut responses,
        &on_update,
        t0 + Duration::from_millis(10),
    );
    assert!(state.vt.screen().contents().contains("Frame1-done"));
    assert_eq!(updates.load(Ordering::SeqCst), 1);

    // Both ?2026l and ?2026h in the same batch: flushes once for the completed frame,
    // while keeping sync active for the new frame.
    process_pty_batch_with_sync(
        b"\x1b[?2026hA",
        &mut scanner,
        &mut state,
        &mut sync,
        &mut responses,
        &on_update,
        t0 + Duration::from_millis(20),
    );
    assert_eq!(updates.load(Ordering::SeqCst), 1);
    process_pty_batch_with_sync(
        b"B\x1b[?2026l\x1b[?2026hC",
        &mut scanner,
        &mut state,
        &mut sync,
        &mut responses,
        &on_update,
        t0 + Duration::from_millis(30),
    );
    assert_eq!(updates.load(Ordering::SeqCst), 2);
    assert!(sync.is_active());

    // Timeout after 150ms flushes deferred update.
    assert!(sync.flush_if_timed_out(&on_update, t0 + Duration::from_millis(185)));
    assert_eq!(updates.load(Ordering::SeqCst), 3);
    assert!(!sync.is_active());
}

#[test]
fn test_scrubbed_terminal_env_vars_includes_columns_and_lines() {
    assert!(SCRUBBED_TERMINAL_ENV_VARS.contains(&"COLUMNS"));
    assert!(SCRUBBED_TERMINAL_ENV_VARS.contains(&"LINES"));
}

#[cfg(unix)]
#[test]
fn test_try_write_bytes_nonblocking_and_would_block_when_contended() {
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let temp = tempfile::tempdir().expect("tempdir");
    let updates = Arc::new(AtomicUsize::new(0));
    let updates_cb = {
        let updates = Arc::clone(&updates);
        Arc::new(move || {
            updates.fetch_add(1, Ordering::SeqCst);
        })
    };
    let session = InteractivePtySession::spawn(temp.path(), 24, 80, Some("/bin/sh"), updates_cb)
        .expect("spawn sh");

    assert_eq!(session.try_write_bytes(b"").expect("empty"), 0);
    let cmd = b"stty -echo; printf '\\nINLINE_OK\\n'; exec sleep 30\n";
    let written = session.try_write_bytes(cmd).expect("inline write");
    assert_eq!(written, cmd.len());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if session
            .snapshot()
            .plain_text()
            .lines()
            .any(|l| l.trim() == "INLINE_OK")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = session.snapshot().plain_text();
    assert!(
        text.lines().any(|l| l.trim() == "INLINE_OK"),
        "expected INLINE_OK before lock contention test; plain_text:\n{text}"
    );

    let mut prev_updates = updates.load(Ordering::SeqCst);
    let mut stable_since = std::time::Instant::now();
    while stable_since.elapsed() < std::time::Duration::from_millis(120)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(15));
        let now_updates = updates.load(Ordering::SeqCst);
        if now_updates != prev_updates {
            prev_updates = now_updates;
            stable_since = std::time::Instant::now();
        }
    }

    {
        let mut guard = session.state.lock().unwrap();
        guard.push_scrollback_row(vec![PtyCell::default()], false);
        guard.scrollback_offset = 1;
    }
    let updates_before = updates.load(Ordering::SeqCst);

    // Contended write_lock must return WouldBlock without resetting scrollback or firing on_update.
    {
        let _guard = session.write_lock.lock().unwrap();
        let err = session
            .try_write_bytes(b"x")
            .expect_err("contended write_lock must return WouldBlock");
        assert_eq!(err.kind(), ErrorKind::WouldBlock);
    }
    assert_eq!(session.state.lock().unwrap().scrollback_offset, 1);
    assert_eq!(updates.load(Ordering::SeqCst), updates_before);

    // Shutdown/exited returns BrokenPipe immediately and is_exited reflects AtomicBool directly.
    session.exited.store(true, Ordering::Release);
    assert!(session.is_exited());
    let err = session
        .try_write_bytes(b"y")
        .expect_err("exited session must return BrokenPipe");
    assert_eq!(err.kind(), ErrorKind::BrokenPipe);
    assert_eq!(session.state.lock().unwrap().scrollback_offset, 1);
    assert_eq!(updates.load(Ordering::SeqCst), updates_before);
    session.exited.store(false, Ordering::Release);
}
