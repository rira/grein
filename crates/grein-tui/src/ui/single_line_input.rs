use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Span;

use crate::search::clamp_char_boundary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleLineEditOutcome {
    Unhandled,
    CursorMoved,
    TextChanged,
}

impl SingleLineEditOutcome {
    pub fn handled(self) -> bool {
        self != Self::Unhandled
    }

    pub fn text_changed(self) -> bool {
        self == Self::TextChanged
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SingleLineInput {
    pub buffer: String,
    pub cursor: usize,
}

impl SingleLineInput {
    pub fn new(initial: impl Into<String>) -> Self {
        let buffer = initial.into();
        let cursor = buffer.len();
        Self { buffer, cursor }
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.buffer = text.into();
        self.cursor = self.buffer.len();
    }

    pub fn clamped_cursor(&self) -> usize {
        clamp_char_boundary(&self.buffer, self.cursor)
    }

    pub fn insert_single_line(&mut self, text: &str) -> bool {
        insert_single_line_into(&mut self.buffer, &mut self.cursor, text)
    }

    pub fn apply_key(&mut self, key: KeyEvent, allow_ctrl_a: bool) -> SingleLineEditOutcome {
        apply_edit_key_to(&mut self.buffer, &mut self.cursor, key, allow_ctrl_a)
    }

    pub fn cursor_display_offset(&self) -> u16 {
        let pos = self.clamped_cursor();
        Span::raw(&self.buffer[..pos]).width() as u16
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(buf: &str, pos: usize) -> usize {
    let mut idx = clamp_char_boundary(buf, pos);
    let mut iter = buf[..idx].char_indices().rev().peekable();
    while let Some(&(byte_idx, ch)) = iter.peek() {
        if is_word_char(ch) {
            break;
        }
        idx = byte_idx;
        iter.next();
    }
    while let Some(&(byte_idx, ch)) = iter.peek() {
        if !is_word_char(ch) {
            break;
        }
        idx = byte_idx;
        iter.next();
    }
    idx
}

fn is_altgr_char(c: char, ctrl: bool, alt: bool) -> bool {
    (!ctrl && !alt)
        || (ctrl && alt && !c.is_ascii_control())
        || (!ctrl && alt && !c.is_ascii_control() && !c.is_ascii_alphanumeric() && c != ' ')
}

pub fn insert_single_line_into(buf: &mut String, cursor: &mut usize, text: &str) -> bool {
    let single_line: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
    if single_line.is_empty() {
        return false;
    }
    let pos = clamp_char_boundary(buf, *cursor);
    buf.insert_str(pos, &single_line);
    *cursor = pos + single_line.len();
    true
}

pub fn apply_edit_key_to(
    buf: &mut String,
    cursor: &mut usize,
    key: KeyEvent,
    allow_ctrl_a: bool,
) -> SingleLineEditOutcome {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let pos = clamp_char_boundary(buf, *cursor);

    match (key.code, ctrl, alt) {
        (KeyCode::Home, false, false) => {
            *cursor = 0;
            SingleLineEditOutcome::CursorMoved
        }
        (KeyCode::Char('a' | 'A'), true, false) if allow_ctrl_a => {
            *cursor = 0;
            SingleLineEditOutcome::CursorMoved
        }
        (KeyCode::End, false, false) | (KeyCode::Char('e' | 'E'), true, false) => {
            *cursor = buf.len();
            SingleLineEditOutcome::CursorMoved
        }
        (KeyCode::Left, false, false) if !shift => {
            if pos > 0 {
                if let Some((idx, _)) = buf[..pos].char_indices().next_back() {
                    *cursor = idx;
                }
            }
            SingleLineEditOutcome::CursorMoved
        }
        (KeyCode::Right, false, false) if !shift => {
            if pos < buf.len() {
                if let Some(ch) = buf[pos..].chars().next() {
                    *cursor = pos + ch.len_utf8();
                }
            }
            SingleLineEditOutcome::CursorMoved
        }
        (KeyCode::Char('u' | 'U'), true, false) => {
            if pos > 0 {
                buf.drain(..pos);
                *cursor = 0;
                SingleLineEditOutcome::TextChanged
            } else {
                SingleLineEditOutcome::Unhandled
            }
        }
        (KeyCode::Char('k' | 'K'), true, false) => {
            if pos < buf.len() {
                buf.truncate(pos);
                *cursor = pos;
                SingleLineEditOutcome::TextChanged
            } else {
                SingleLineEditOutcome::Unhandled
            }
        }
        (KeyCode::Char('w' | 'W'), true, false) => {
            if pos > 0 {
                let start = prev_word_boundary(buf, pos);
                buf.drain(start..pos);
                *cursor = start;
                SingleLineEditOutcome::TextChanged
            } else {
                SingleLineEditOutcome::Unhandled
            }
        }
        (KeyCode::Backspace, false, false) => {
            if pos > 0 {
                if let Some((idx, _)) = buf[..pos].char_indices().next_back() {
                    buf.remove(idx);
                    *cursor = idx;
                }
                SingleLineEditOutcome::TextChanged
            } else {
                SingleLineEditOutcome::Unhandled
            }
        }
        (KeyCode::Delete, false, false) => {
            if pos < buf.len() {
                buf.remove(pos);
                *cursor = pos;
                SingleLineEditOutcome::TextChanged
            } else {
                SingleLineEditOutcome::Unhandled
            }
        }
        (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
            buf.insert(pos, c);
            *cursor = pos + c.len_utf8();
            SingleLineEditOutcome::TextChanged
        }
        _ => SingleLineEditOutcome::Unhandled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_input_edits_utf8_and_word_kill() {
        let mut input = SingleLineInput::new("héllo world");
        assert_eq!(
            input.apply_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE), true),
            SingleLineEditOutcome::CursorMoved
        );
        assert_eq!(input.cursor, 0);
        assert_eq!(
            input.apply_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), true),
            SingleLineEditOutcome::CursorMoved
        );
        assert_eq!(input.cursor, 1);
        assert_eq!(
            input.apply_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), true),
            SingleLineEditOutcome::CursorMoved
        );
        assert_eq!(input.cursor, "héllo world".len());
        assert_eq!(
            input.apply_key(
                KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
                true
            ),
            SingleLineEditOutcome::TextChanged
        );
        assert_eq!(input.buffer, "héllo ");
        assert!(input.insert_single_line("rust\nlang"));
        assert_eq!(input.buffer, "héllo rustlang");
        assert_eq!(
            input.apply_key(
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
                true
            ),
            SingleLineEditOutcome::CursorMoved
        );
        assert_eq!(
            input.apply_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), true),
            SingleLineEditOutcome::CursorMoved
        );
        assert_eq!(
            input.apply_key(
                KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
                true
            ),
            SingleLineEditOutcome::TextChanged
        );
        assert_eq!(input.buffer, "h");
    }

    #[test]
    fn single_line_input_accepts_option_symbols_and_rejects_unbound_alt_alnum_and_space() {
        let mut input = SingleLineInput::new("");
        for ch in ['@', '$', '|', '[', ']', '{', '}', '\\', '~', '£', '€'] {
            assert_eq!(
                input.apply_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT), true),
                SingleLineEditOutcome::TextChanged,
                "Option/Alt+{ch:?} should insert"
            );
        }
        assert_eq!(input.buffer, "@$|[]{}\\~£€");

        for ch in ['2', 'g', 'k', 'b', 'f', 'd', 'c', ' '] {
            assert_eq!(
                input.apply_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT), true),
                SingleLineEditOutcome::Unhandled,
                "Alt+{ch:?} must remain unhandled"
            );
        }
        assert_eq!(input.buffer, "@$|[]{}\\~£€");
    }
}
