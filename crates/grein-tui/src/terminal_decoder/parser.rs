#[path = "parser_helpers.rs"]
mod parser_helpers;

use parser_helpers::{
    decode_csi_sequence, decode_mouse_kind, decode_mouse_modifiers, decode_ss3_sequence,
};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent};

const MAX_CSI_LEN: usize = 256;
const MAX_SS3_LEN: usize = 32;
const MAX_STRING_SEQ_LEN: usize = 65_536;
const MAX_PASTE_LEN: usize = 16 * 1024 * 1024;
const PASTE_END_MARKER: &[u8] = b"\x1b[201~";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedInput {
    pub event: Event,
    pub raw_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KittyProbeReply {
    KittyFlags(u8),
    PrimaryDeviceAttributes,
}

#[derive(Debug, Default)]
pub struct KittyProbeScanner {
    buf: Vec<u8>,
    pub kitty_flags: Option<u8>,
    pub da1_seen: bool,
    pub buffered_bytes: Vec<u8>,
}

impl KittyProbeScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        self.drain_complete();
    }

    pub fn finish(&mut self) -> Vec<u8> {
        self.drain_complete();
        if !self.buf.is_empty() {
            self.buffered_bytes.append(&mut self.buf);
        }
        std::mem::take(&mut self.buffered_bytes)
    }

    fn drain_complete(&mut self) {
        let mut cursor = 0;
        while cursor < self.buf.len() {
            let Some(rel_esc) = self.buf[cursor..].iter().position(|&b| b == 0x1b) else {
                self.buffered_bytes.extend_from_slice(&self.buf[cursor..]);
                cursor = self.buf.len();
                break;
            };
            self.buffered_bytes
                .extend_from_slice(&self.buf[cursor..cursor + rel_esc]);
            cursor += rel_esc;
            let rem = &self.buf[cursor..];
            if rem.len() < 2 {
                break;
            }
            if rem[1] != b'[' {
                self.buffered_bytes.push(rem[0]);
                cursor += 1;
                continue;
            }
            if rem.len() < 3 {
                break;
            }
            if rem[2] != b'?' {
                self.buffered_bytes.extend_from_slice(&rem[..2]);
                cursor += 2;
                continue;
            }
            let Some(final_off) = rem[3..].iter().position(|&b| (0x40..=0x7e).contains(&b)) else {
                if rem.len() > MAX_CSI_LEN {
                    self.buffered_bytes.extend_from_slice(rem);
                    cursor = self.buf.len();
                }
                break;
            };
            let seq_end = 3 + final_off + 1;
            match parse_probe_csi(&rem[3..3 + final_off], rem[3 + final_off]) {
                Some(KittyProbeReply::KittyFlags(flags)) => self.kitty_flags = Some(flags),
                Some(KittyProbeReply::PrimaryDeviceAttributes) => self.da1_seen = true,
                None => self.buffered_bytes.extend_from_slice(&rem[..seq_end]),
            }
            cursor += seq_end;
        }
        if cursor > 0 {
            self.buf.drain(..cursor);
        }
    }
}

pub fn extract_kitty_probe_replies(bytes: &[u8]) -> (Option<u8>, bool, Vec<u8>) {
    let mut scanner = KittyProbeScanner::new();
    scanner.feed(bytes);
    let leftover = scanner.finish();
    (scanner.kitty_flags, scanner.da1_seen, leftover)
}

fn parse_probe_csi(params: &[u8], final_byte: u8) -> Option<KittyProbeReply> {
    let text = std::str::from_utf8(params).ok()?;
    match final_byte {
        b'u' => Some(KittyProbeReply::KittyFlags(
            text.parse::<u16>().ok()?.min(u16::from(u8::MAX)) as u8,
        )),
        b'c' if text.bytes().all(|b| b.is_ascii_digit() || b == b';') => {
            Some(KittyProbeReply::PrimaryDeviceAttributes)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Ground,
    EscPending,
    Csi,
    Ss3,
    Delimited { allow_bel: bool, saw_esc: bool },
    X10Mouse,
    BracketedPaste,
    Utf8 { expected_len: usize, alt: bool },
}

#[derive(Debug)]
pub struct TerminalInputDecoder {
    state: State,
    raw: Vec<u8>,
    utf8_buf: Vec<u8>,
    paste_buf: Vec<u8>,
    paste_tail: [u8; 6],
    paste_tail_len: u8,
    paste_bytes_seen: usize,
}

impl Default for TerminalInputDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalInputDecoder {
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            raw: Vec::with_capacity(64),
            utf8_buf: Vec::with_capacity(4),
            paste_buf: Vec::new(),
            paste_tail: [0; 6],
            paste_tail_len: 0,
            paste_bytes_seen: 0,
        }
    }

    pub fn has_pending_esc(&self) -> bool {
        matches!(self.state, State::EscPending)
    }

    pub fn has_pending_idle_flush(&self) -> bool {
        match self.state {
            State::EscPending => true,
            State::Csi => self.raw == b"\x1b[",
            State::Ss3 => self.raw.len() == 2 && self.raw[1] == b'O',
            State::Delimited {
                allow_bel: false,
                saw_esc: false,
            } => self.raw.len() == 2 && matches!(self.raw[1], b'P' | b'X' | b'^' | b'_'),
            _ => false,
        }
    }

    pub fn flush_pending_esc(&mut self) -> Option<DecodedInput> {
        if !matches!(self.state, State::EscPending) {
            return None;
        }
        let raw_bytes = std::mem::take(&mut self.raw);
        self.state = State::Ground;
        Some(DecodedInput {
            event: Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            raw_bytes,
        })
    }

    pub fn flush_idle(&mut self) -> Option<DecodedInput> {
        if matches!(self.state, State::EscPending) {
            return self.flush_pending_esc();
        }
        if !self.has_pending_idle_flush() {
            return None;
        }
        let b = self.raw[1];
        let key = decode_single_ascii(b, KeyModifiers::ALT)?;
        let raw_bytes = std::mem::take(&mut self.raw);
        self.state = State::Ground;
        Some(DecodedInput {
            event: Event::Key(key),
            raw_bytes,
        })
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<DecodedInput> {
        let mut out = Vec::new();
        for &b in bytes {
            self.step(b, &mut out);
        }
        out
    }

    fn reset(&mut self) {
        self.state = State::Ground;
        self.raw.clear();
        self.utf8_buf.clear();
        self.paste_buf.clear();
        self.paste_tail_len = 0;
        self.paste_bytes_seen = 0;
    }

    fn reenter_esc(&mut self) {
        self.raw.clear();
        self.raw.push(0x1b);
        self.state = State::EscPending;
    }

    fn emit_event(&mut self, event: Event, out: &mut Vec<DecodedInput>) {
        out.push(DecodedInput {
            event,
            raw_bytes: std::mem::take(&mut self.raw),
        });
        self.state = State::Ground;
    }

    fn step(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        match self.state {
            State::Ground => self.step_ground(b, out),
            State::EscPending => self.step_esc_pending(b, out),
            State::Csi => self.step_csi(b, out),
            State::Ss3 => self.step_ss3(b, out),
            State::Delimited { allow_bel, saw_esc } => self.step_delimited(b, allow_bel, saw_esc),
            State::X10Mouse => self.step_x10_mouse(b, out),
            State::BracketedPaste => self.step_bracketed_paste(b, out),
            State::Utf8 { expected_len, alt } => self.step_utf8(b, expected_len, alt, out),
        }
    }

    fn step_ground(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        self.raw.clear();
        self.raw.push(b);
        if b == 0x1b {
            self.state = State::EscPending;
        } else if b < 0x80 {
            if let Some(key) = decode_single_ascii(b, KeyModifiers::NONE) {
                self.emit_event(Event::Key(key), out);
            } else {
                self.reset();
            }
        } else {
            self.begin_utf8(b, false);
        }
    }

    fn step_esc_pending(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        if b == 0x1b {
            out.push(DecodedInput {
                event: Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                raw_bytes: std::mem::take(&mut self.raw),
            });
            self.reenter_esc();
            return;
        }
        self.raw.push(b);
        match b {
            b'[' => self.state = State::Csi,
            b'O' => self.state = State::Ss3,
            b']' => {
                self.state = State::Delimited {
                    allow_bel: true,
                    saw_esc: false,
                }
            }
            b'P' | b'^' | b'_' | b'X' => {
                self.state = State::Delimited {
                    allow_bel: false,
                    saw_esc: false,
                }
            }
            0x00..=0x7f => {
                if let Some(key) = decode_single_ascii(b, KeyModifiers::ALT) {
                    self.emit_event(Event::Key(key), out);
                } else {
                    self.reset();
                }
            }
            _ => self.begin_utf8(b, true),
        }
    }

    fn begin_utf8(&mut self, lead: u8, alt: bool) {
        if let Some(expected_len) = utf8_expected_len(lead) {
            self.utf8_buf.clear();
            self.utf8_buf.push(lead);
            self.state = State::Utf8 { expected_len, alt };
        } else {
            self.reset();
        }
    }

    fn step_utf8(&mut self, b: u8, expected_len: usize, alt: bool, out: &mut Vec<DecodedInput>) {
        if (b & 0b1100_0000) != 0b1000_0000 {
            self.reset();
            self.step_ground(b, out);
            return;
        }
        self.raw.push(b);
        self.utf8_buf.push(b);
        if self.utf8_buf.len() < expected_len {
            return;
        }
        let mods = if alt {
            KeyModifiers::ALT
        } else {
            KeyModifiers::NONE
        };
        if let Some(ch) = std::str::from_utf8(&self.utf8_buf)
            .ok()
            .and_then(|s| s.chars().next())
        {
            self.utf8_buf.clear();
            self.emit_event(Event::Key(KeyEvent::new(KeyCode::Char(ch), mods)), out);
        } else {
            self.reset();
        }
    }

    fn step_csi(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        if b == 0x1b {
            if self.raw == b"\x1b[" {
                if let Some(ev) = self.flush_idle() {
                    out.push(ev);
                }
            }
            self.reenter_esc();
            return;
        }
        if self.raw == b"\x1b[" && !(0x20..=0x7e).contains(&b) {
            if let Some(ev) = self.flush_idle() {
                out.push(ev);
            }
            self.step(b, out);
            return;
        }
        self.raw.push(b);
        // X10 mouse uses 3 raw bytes after \x1b[M that may fall outside 0x40..=0x7e.
        if self.raw.len() == 3 && b == b'M' {
            self.state = State::X10Mouse;
            return;
        }
        if (0x20..=0x3f).contains(&b) {
            if self.raw.len() >= MAX_CSI_LEN {
                self.reset();
            }
        } else if (0x40..=0x7e).contains(&b) {
            let body = &self.raw[2..self.raw.len() - 1];
            if body == b"200" && b == b'~' {
                self.paste_buf.clear();
                self.paste_tail_len = 0;
                self.paste_bytes_seen = 0;
                self.state = State::BracketedPaste;
            } else if let Some(event) = decode_csi_sequence(body, b) {
                self.emit_event(event, out);
            } else {
                self.reset();
            }
        } else {
            self.reset();
        }
    }

    fn step_ss3(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        if b == 0x1b {
            self.reenter_esc();
            return;
        }
        self.raw.push(b);
        if b.is_ascii_digit() || b == b';' || b == b':' {
            if self.raw.len() >= MAX_SS3_LEN {
                self.reset();
            }
        } else if (0x40..=0x7e).contains(&b) {
            let params = &self.raw[2..self.raw.len() - 1];
            if let Some(key) = decode_ss3_sequence(params, b) {
                self.emit_event(Event::Key(key), out);
            } else {
                self.reset();
            }
        } else {
            self.reset();
        }
    }

    fn step_delimited(&mut self, b: u8, allow_bel: bool, saw_esc: bool) {
        if (allow_bel && b == 0x07) || (saw_esc && b == b'\\') {
            self.reset();
            return;
        }
        self.raw.push(b);
        if self.raw.len() >= MAX_STRING_SEQ_LEN {
            self.reset();
        } else {
            self.state = State::Delimited {
                allow_bel,
                saw_esc: b == 0x1b,
            };
        }
    }

    fn step_x10_mouse(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        self.raw.push(b);
        if self.raw.len() < 6 {
            return;
        }
        let cb = self.raw[3].saturating_sub(32);
        let column = u16::from(self.raw[4].saturating_sub(33));
        let row = u16::from(self.raw[5].saturating_sub(33));
        self.emit_event(
            Event::Mouse(MouseEvent {
                kind: decode_mouse_kind(cb, false),
                column,
                row,
                modifiers: decode_mouse_modifiers(cb),
            }),
            out,
        );
    }

    fn step_bracketed_paste(&mut self, b: u8, out: &mut Vec<DecodedInput>) {
        if self.raw.len() < MAX_PASTE_LEN + PASTE_END_MARKER.len() + 6 {
            self.raw.push(b);
        }
        self.paste_bytes_seen = self.paste_bytes_seen.saturating_add(1);
        if self.paste_buf.len() < MAX_PASTE_LEN {
            self.paste_buf.push(b);
        }
        if (self.paste_tail_len as usize) < PASTE_END_MARKER.len() {
            self.paste_tail[self.paste_tail_len as usize] = b;
            self.paste_tail_len += 1;
        } else {
            self.paste_tail.copy_within(1.., 0);
            self.paste_tail[PASTE_END_MARKER.len() - 1] = b;
        }
        if self.paste_tail_len as usize == PASTE_END_MARKER.len()
            && self.paste_tail == PASTE_END_MARKER
        {
            let content_len = self.paste_bytes_seen.saturating_sub(PASTE_END_MARKER.len());
            let keep_len = self.paste_buf.len().min(content_len);
            let slice = if content_len > MAX_PASTE_LEN {
                truncate_to_valid_utf8_end(&self.paste_buf[..keep_len])
            } else {
                &self.paste_buf[..keep_len]
            };
            let text = String::from_utf8_lossy(slice).into_owned();
            self.paste_buf.clear();
            self.paste_tail_len = 0;
            self.paste_bytes_seen = 0;
            self.emit_event(Event::Paste(text), out);
        }
    }
}

fn truncate_to_valid_utf8_end(bytes: &[u8]) -> &[u8] {
    let scan_from = bytes.len().saturating_sub(4);
    if let Some(rel) = bytes[scan_from..]
        .iter()
        .rposition(|&b| (b & 0b1100_0000) != 0b1000_0000)
    {
        let lead_idx = scan_from + rel;
        if let Err(err) = std::str::from_utf8(&bytes[lead_idx..]) {
            if err.error_len().is_none() {
                return &bytes[..lead_idx];
            }
        }
    }
    bytes
}

fn utf8_expected_len(lead: u8) -> Option<usize> {
    match lead {
        0xc2..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf4 => Some(4),
        _ => None,
    }
}

fn decode_single_ascii(b: u8, base_mods: KeyModifiers) -> Option<KeyEvent> {
    let (code, extra) = match b {
        0x00 => (KeyCode::Char(' '), KeyModifiers::CONTROL),
        0x09 => (KeyCode::Tab, KeyModifiers::NONE),
        0x0d => (KeyCode::Enter, KeyModifiers::NONE),
        0x7f => (KeyCode::Backspace, KeyModifiers::NONE),
        0x08 if base_mods.contains(KeyModifiers::ALT) => (KeyCode::Backspace, KeyModifiers::NONE),
        0x01..=0x1a => (KeyCode::Char((b - 1 + b'a') as char), KeyModifiers::CONTROL),
        0x1c => (KeyCode::Char('\\'), KeyModifiers::CONTROL),
        0x1d => (KeyCode::Char(']'), KeyModifiers::CONTROL),
        0x1e => (KeyCode::Char('^'), KeyModifiers::CONTROL),
        0x1f => (KeyCode::Char('_'), KeyModifiers::CONTROL),
        b'A'..=b'Z' => (KeyCode::Char(b as char), KeyModifiers::SHIFT),
        0x20..=0x7e => (KeyCode::Char(b as char), KeyModifiers::NONE),
        _ => return None,
    };
    Some(KeyEvent::new(code, base_mods | extra))
}
