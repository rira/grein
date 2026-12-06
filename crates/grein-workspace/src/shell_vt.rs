use std::collections::VecDeque;
use std::fmt::Write as _;

use crate::pty_session::csi_compat::apply_parser_effect;
use crate::pty_session::reader::did_wrap_scroll;
use crate::pty_session::scanner::{ScannerEvent, TerminalScanner};
use crate::pty_session::state::capture_screen_row;
use crate::pty_session::{PtyCell, PtyColor};

pub(crate) const BANG_PTY_ROWS: u16 = 40;
pub(crate) const BANG_PTY_COLS: u16 = 120;
const MIN_RAW_PTY_BUFFER_BYTES: usize = 1_048_576;
const DEFAULT_MAX_SCROLLBACK_LINES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct CellStyle {
    fg: PtyColor,
    bg: PtyColor,
    bold: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
}

impl CellStyle {
    fn from_cell(cell: &PtyCell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            bold: cell.bold,
            italic: cell.italic,
            underline: cell.underline,
            inverse: cell.inverse,
        }
    }
}

pub(crate) struct ShellVtEmulator {
    parser: vt100::Parser,
    scanner: TerminalScanner,
    scroll_top: u16,
    scroll_bottom: u16,
    completed_scrollback: VecDeque<String>,
    pending_scrollback_cells: Vec<PtyCell>,
    max_scrollback_lines: usize,
}

impl ShellVtEmulator {
    #[cfg(test)]
    pub(crate) fn new(rows: u16, cols: u16) -> Self {
        Self::with_scrollback_limit(rows, cols, DEFAULT_MAX_SCROLLBACK_LINES)
    }

    pub(crate) fn with_scrollback_limit(rows: u16, cols: u16, max_scrollback_lines: usize) -> Self {
        let rows = rows.max(1);
        let cols = cols.max(1);
        Self {
            parser: vt100::Parser::new(rows, cols, 0),
            scanner: TerminalScanner::default(),
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
            completed_scrollback: VecDeque::new(),
            pending_scrollback_cells: Vec::new(),
            max_scrollback_lines,
        }
    }

    fn scroll_region_active(&self) -> bool {
        let (rows, _) = self.parser.screen().size();
        self.scroll_top != 0 || self.scroll_bottom != rows.saturating_sub(1)
    }

    fn set_scroll_region(&mut self, top: u16, bottom: u16) {
        let (rows, _) = self.parser.screen().size();
        let max_row = rows.saturating_sub(1);
        let top = top.saturating_sub(1);
        let bottom = if bottom == 0 {
            max_row
        } else {
            (bottom - 1).min(max_row)
        };
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = max_row;
        }
    }

    fn clear_scrollback(&mut self) {
        self.completed_scrollback.clear();
        self.pending_scrollback_cells.clear();
    }

    fn reset(&mut self) {
        let (rows, _) = self.parser.screen().size();
        self.clear_scrollback();
        self.scroll_top = 0;
        self.scroll_bottom = rows.saturating_sub(1);
    }

    fn push_scrollback_row(&mut self, row: Vec<PtyCell>, wrapped: bool) {
        self.pending_scrollback_cells.extend(row);
        if !wrapped {
            let line = render_styled_cells(&self.pending_scrollback_cells);
            if self.max_scrollback_lines > 0 {
                while self.completed_scrollback.len() >= self.max_scrollback_lines {
                    self.completed_scrollback.pop_front();
                }
                self.completed_scrollback.push_back(line);
            }
            self.pending_scrollback_cells.clear();
        }
    }

    pub(crate) fn process(&mut self, data: &[u8]) {
        for &byte in data {
            let (rows, cols) = self.parser.screen().size();
            let alt = self.parser.screen().alternate_screen();
            let can_scroll = !alt && !self.scroll_region_active() && rows > 0 && cols > 0;
            let prev_pos = self.parser.screen().cursor_position();

            let candidate_lf_scroll = can_scroll
                && self.scanner.executes_c0()
                && matches!(byte, 0x0a..=0x0c)
                && prev_pos.0 == rows - 1;
            let candidate_wrap_scroll = can_scroll
                && self.scanner.will_print_byte(byte)
                && prev_pos.0 == rows - 1
                && prev_pos.1 >= cols.saturating_sub(2);
            let candidate_row0 = if candidate_lf_scroll || candidate_wrap_scroll {
                Some((
                    capture_screen_row(self.parser.screen(), 0, cols),
                    self.parser.screen().row_wrapped(0),
                ))
            } else {
                None
            };

            let event = self.scanner.feed_byte(byte);
            let candidate_su_rows = match event {
                Some(ScannerEvent::ScrollUp(count)) if can_scroll => {
                    let actual = count.min(rows);
                    Some(
                        (0..actual)
                            .map(|r| {
                                (
                                    capture_screen_row(self.parser.screen(), r, cols),
                                    self.parser.screen().row_wrapped(r),
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                }
                _ => None,
            };

            self.parser.process(std::slice::from_ref(&byte));

            if let Some((row0, row0_wrapped)) = candidate_row0 {
                let scrolled = candidate_lf_scroll
                    || did_wrap_scroll(self.parser.screen(), rows, cols, prev_pos.1);
                if scrolled {
                    self.push_scrollback_row(row0, row0_wrapped);
                }
            }
            if let Some(su_rows) = candidate_su_rows {
                for (row, wrapped) in su_rows {
                    self.push_scrollback_row(row, wrapped);
                }
            }
            if let Some(ev) = event {
                match ev {
                    ScannerEvent::ScrollRegion { top, bottom } => {
                        self.set_scroll_region(top, bottom);
                    }
                    ScannerEvent::Reset => self.reset(),
                    ScannerEvent::Compat(effect) => {
                        let mut cleared = false;
                        apply_parser_effect(
                            &effect,
                            &mut self.parser,
                            &mut || cleared = true,
                            &mut |_| {},
                        );
                        if cleared {
                            self.clear_scrollback();
                        }
                    }
                    ScannerEvent::DeviceStatus
                    | ScannerEvent::CursorPosition
                    | ScannerEvent::DecCursorPosition
                    | ScannerEvent::PrimaryDeviceAttributes
                    | ScannerEvent::SecondaryDeviceAttributes
                    | ScannerEvent::OscForegroundColorQuery
                    | ScannerEvent::OscBackgroundColorQuery
                    | ScannerEvent::OscCwd(_)
                    | ScannerEvent::ScrollUp(_) => {}
                }
            }
        }
    }

    pub(crate) fn render(&self) -> String {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let (cursor_row, _) = screen.cursor_position();
        let alt = screen.alternate_screen();

        let mut lines: Vec<String> = if alt {
            Vec::new()
        } else {
            self.completed_scrollback.iter().cloned().collect()
        };
        let has_non_empty_scrollback = !alt && lines.iter().any(|l| !l.is_empty());

        let mut current_cells = if alt {
            Vec::new()
        } else {
            self.pending_scrollback_cells.clone()
        };
        let mut last_non_empty_visible_row: Option<u16> = None;

        for r in 0..rows {
            current_cells.extend(capture_screen_row(screen, r, cols));
            if !screen.row_wrapped(r) {
                let rendered = render_styled_cells(&current_cells);
                current_cells.clear();
                if !rendered.is_empty() {
                    last_non_empty_visible_row = Some(r);
                }
                lines.push(rendered);
            }
        }
        if !current_cells.is_empty() {
            let rendered = render_styled_cells(&current_cells);
            if !rendered.is_empty() {
                last_non_empty_visible_row = Some(rows.saturating_sub(1));
            }
            lines.push(rendered);
        }

        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }

        if lines.is_empty() {
            return String::new();
        }

        let mut out = lines.join("\n");
        let trailing_newline = match last_non_empty_visible_row {
            Some(r) => cursor_row > r,
            None => has_non_empty_scrollback,
        };
        if trailing_newline {
            out.push('\n');
        }
        out
    }
}

pub(crate) struct ShellVtCapture {
    output_limit: usize,
    raw_limit: usize,
    raw_bytes_fed: usize,
    raw_exceeded: bool,
    emulator: ShellVtEmulator,
}

impl ShellVtCapture {
    pub(crate) fn new(output_limit: usize) -> Self {
        let raw_limit = output_limit
            .saturating_mul(16)
            .max(MIN_RAW_PTY_BUFFER_BYTES);
        let scrollback_limit = (output_limit / 4).max(DEFAULT_MAX_SCROLLBACK_LINES);
        Self {
            output_limit,
            raw_limit,
            raw_bytes_fed: 0,
            raw_exceeded: false,
            emulator: ShellVtEmulator::with_scrollback_limit(
                BANG_PTY_ROWS,
                BANG_PTY_COLS,
                scrollback_limit,
            ),
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) {
        if self.raw_bytes_fed >= self.raw_limit {
            if !chunk.is_empty() {
                self.raw_exceeded = true;
            }
            return;
        }
        let remaining = self.raw_limit - self.raw_bytes_fed;
        let take = remaining.min(chunk.len());
        self.emulator.process(&chunk[..take]);
        self.raw_bytes_fed += take;
        if chunk.len() > take {
            self.raw_exceeded = true;
        }
    }

    pub(crate) fn format_output(&mut self, truncated_suffix: &str) -> String {
        let mut rendered = self.emulator.render();
        if rendered.len() <= self.output_limit && !self.raw_exceeded {
            return rendered;
        }
        if rendered.len() <= self.output_limit {
            rendered.push_str(truncated_suffix);
            return rendered;
        }
        let mut end = self.output_limit.min(rendered.len());
        while end > 0 && !rendered.is_char_boundary(end) {
            end -= 1;
        }
        end = avoid_splitting_ansi_escape(&rendered, end);
        let mut out = String::with_capacity(end + truncated_suffix.len());
        out.push_str(&rendered[..end]);
        out.push_str(truncated_suffix);
        out
    }
}

fn avoid_splitting_ansi_escape(text: &str, end: usize) -> usize {
    let bytes = &text.as_bytes()[..end];
    let search_start = bytes.len().saturating_sub(32);
    let Some(rel_esc) = bytes[search_start..].iter().rposition(|&b| b == 0x1b) else {
        return end;
    };
    let esc_idx = search_start + rel_esc;
    if esc_idx + 1 == end {
        return esc_idx;
    }
    if bytes[esc_idx + 1] == b'[' {
        let terminated = bytes[esc_idx + 2..].iter().any(|&b| (0x40..=0x7e).contains(&b));
        if !terminated {
            return esc_idx;
        }
    }
    end
}

fn cell_is_significant(cell: &PtyCell) -> bool {
    (!cell.contents.is_empty() && cell.contents != " ")
        || CellStyle::from_cell(cell) != CellStyle::default()
}

fn render_styled_cells(cells: &[PtyCell]) -> String {
    let Some(last_idx) = cells.iter().rposition(cell_is_significant) else {
        return String::new();
    };
    let mut out = String::new();
    let mut current_style = CellStyle::default();
    for cell in &cells[..=last_idx] {
        if cell.is_wide_continuation {
            continue;
        }
        let next_style = CellStyle::from_cell(cell);
        if next_style != current_style {
            write_sgr_transition(&mut out, current_style, next_style);
            current_style = next_style;
        }
        if cell.contents.is_empty() {
            out.push(' ');
        } else {
            out.push_str(&cell.contents);
        }
    }
    if current_style != CellStyle::default() {
        out.push_str("\x1b[0m");
    }
    out
}

fn write_sgr_transition(out: &mut String, from: CellStyle, to: CellStyle) {
    if to == CellStyle::default() {
        out.push_str("\x1b[0m");
        return;
    }
    let needs_reset = (from.fg != PtyColor::Default && to.fg == PtyColor::Default)
        || (from.bg != PtyColor::Default && to.bg == PtyColor::Default)
        || (from.bold && !to.bold)
        || (from.italic && !to.italic)
        || (from.underline && !to.underline)
        || (from.inverse && !to.inverse);

    let effective_from = if needs_reset {
        CellStyle::default()
    } else {
        from
    };

    out.push_str("\x1b[");
    let mut first = true;
    let mut push_sep = |buf: &mut String| {
        if first {
            first = false;
        } else {
            buf.push(';');
        }
    };

    if needs_reset {
        push_sep(out);
        out.push('0');
    }
    if to.fg != effective_from.fg {
        push_sep(out);
        write_sgr_color(out, to.fg, false);
    }
    if to.bg != effective_from.bg {
        push_sep(out);
        write_sgr_color(out, to.bg, true);
    }
    if to.bold && !effective_from.bold {
        push_sep(out);
        out.push('1');
    }
    if to.italic && !effective_from.italic {
        push_sep(out);
        out.push('3');
    }
    if to.underline && !effective_from.underline {
        push_sep(out);
        out.push('4');
    }
    if to.inverse && !effective_from.inverse {
        push_sep(out);
        out.push('7');
    }
    out.push('m');
}

fn write_sgr_color(out: &mut String, color: PtyColor, is_bg: bool) {
    let base = if is_bg { 40u8 } else { 30u8 };
    let bright_base = if is_bg { 100u8 } else { 90u8 };
    let ext_prefix = if is_bg { 48u8 } else { 38u8 };
    match color {
        PtyColor::Default => {
            let _ = write!(out, "{}", base + 9);
        }
        PtyColor::Indexed(idx) if idx < 8 => {
            let _ = write!(out, "{}", base + idx);
        }
        PtyColor::Indexed(idx) if idx < 16 => {
            let _ = write!(out, "{}", bright_base + (idx - 8));
        }
        PtyColor::Indexed(idx) => {
            let _ = write!(out, "{ext_prefix};5;{idx}");
        }
        PtyColor::Rgb(r, g, b) => {
            let _ = write!(out, "{ext_prefix};2;{r};{g};{b}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shell_vt_rejoins_soft_wrapped_lines_and_trims_trailing_spaces() {
        let mut emu = ShellVtEmulator::new(4, 10);
        emu.process(b"1234567890ABCD   \r\nnext   \r\n\r\n");
        assert_eq!(emu.render(), "1234567890ABCD\nnext\n");
    }

    #[test]
    fn test_shell_vt_preserves_sgr_and_scrollback() {
        let mut emu = ShellVtEmulator::new(3, 20);
        emu.process(b"\x1b[32mtop\x1b[0m\r\nmid\r\nlow\r\n\x1b[1;34mend\x1b[0m\r\n");
        let rendered = emu.render();
        assert_eq!(rendered, "\x1b[32mtop\x1b[0m\nmid\nlow\n\x1b[34;1mend\x1b[0m\n");
    }

    #[test]
    fn test_shell_vt_capture_avoids_splitting_sgr_on_truncation() {
        let mut cap = ShellVtCapture::new(6);
        cap.push(b"\x1b[32mhello\x1b[0m");
        assert_eq!(cap.format_output("\n...[truncated]"), "\x1b[32mh\n...[truncated]");
    }

    #[test]
    fn test_shell_vt_capture_caps_completed_scrollback_proportionally() {
        let mut cap = ShellVtCapture::new(4096);
        let flood = "line\r\n".repeat(3000);
        cap.push(flood.as_bytes());
        assert_eq!(cap.emulator.completed_scrollback.len(), 1024);

        let mut large_cap = ShellVtCapture::new(8192);
        let large_flood = "x\r\n".repeat(4000);
        large_cap.push(large_flood.as_bytes());
        assert_eq!(large_cap.emulator.completed_scrollback.len(), 2048);
    }
}
