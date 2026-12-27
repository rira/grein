use std::collections::VecDeque;
use std::fmt::Write as _;

use crate::pty_session::scanner::TerminalScanner;
use crate::pty_session::state::capture_screen_row;
use crate::pty_session::vt_tracker::{ScrollbackSink, TrackedVtParser};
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

struct ShellScrollback {
    completed_scrollback: VecDeque<String>,
    pending_scrollback_cells: Vec<PtyCell>,
    max_scrollback_lines: usize,
}

impl ShellScrollback {
    fn new(max_scrollback_lines: usize) -> Self {
        Self {
            completed_scrollback: VecDeque::new(),
            pending_scrollback_cells: Vec::new(),
            max_scrollback_lines,
        }
    }
}

impl ScrollbackSink for ShellScrollback {
    fn push_row(&mut self, row: Vec<PtyCell>, wrapped: bool) {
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

    fn clear(&mut self) {
        self.completed_scrollback.clear();
        self.pending_scrollback_cells.clear();
    }
}

pub(crate) struct ShellVtEmulator {
    vt: TrackedVtParser,
    scanner: TerminalScanner,
    scrollback: ShellScrollback,
}

impl ShellVtEmulator {
    #[cfg(test)]
    pub(crate) fn new(rows: u16, cols: u16) -> Self {
        Self::with_scrollback_limit(rows, cols, DEFAULT_MAX_SCROLLBACK_LINES)
    }

    pub(crate) fn with_scrollback_limit(rows: u16, cols: u16, max_scrollback_lines: usize) -> Self {
        let rows = rows.max(crate::pty_session::MIN_PTY_ROWS);
        let cols = cols.max(crate::pty_session::MIN_PTY_COLS);
        Self {
            vt: TrackedVtParser::new(rows, cols),
            scanner: TerminalScanner::default(),
            scrollback: ShellScrollback::new(max_scrollback_lines),
        }
    }

    pub(crate) fn process(&mut self, data: &[u8]) {
        self.vt.process_bytes(
            data,
            &mut self.scanner,
            &mut self.scrollback,
            &mut |_, _| {},
            &mut |_| {},
        );
    }

    pub(crate) fn render(&self) -> String {
        let screen = self.vt.screen();
        let (rows, cols) = screen.size();
        let (cursor_row, _) = screen.cursor_position();
        let alt = screen.alternate_screen();

        let mut lines: Vec<String> = if alt {
            Vec::new()
        } else {
            self.scrollback
                .completed_scrollback
                .iter()
                .cloned()
                .collect()
        };
        let has_non_empty_scrollback = !alt && lines.iter().any(|l| !l.is_empty());

        let mut current_cells = if alt {
            Vec::new()
        } else {
            self.scrollback.pending_scrollback_cells.clone()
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
        let terminated = bytes[esc_idx + 2..]
            .iter()
            .any(|&b| (0x40..=0x7e).contains(&b));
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
        assert_eq!(
            rendered,
            "\x1b[32mtop\x1b[0m\nmid\nlow\n\x1b[34;1mend\x1b[0m\n"
        );
    }

    #[test]
    fn test_shell_vt_capture_avoids_splitting_sgr_on_truncation() {
        let mut cap = ShellVtCapture::new(6);
        cap.push(b"\x1b[32mhello\x1b[0m");
        assert_eq!(
            cap.format_output("\n...[truncated]"),
            "\x1b[32mh\n...[truncated]"
        );
    }

    #[test]
    fn test_shell_vt_capture_caps_completed_scrollback_proportionally() {
        let mut cap = ShellVtCapture::new(4096);
        let flood = "line\r\n".repeat(3000);
        cap.push(flood.as_bytes());
        assert_eq!(cap.emulator.scrollback.completed_scrollback.len(), 1024);

        let mut large_cap = ShellVtCapture::new(8192);
        let large_flood = "x\r\n".repeat(4000);
        large_cap.push(large_flood.as_bytes());
        assert_eq!(
            large_cap.emulator.scrollback.completed_scrollback.len(),
            2048
        );
    }

    #[test]
    fn test_shell_vt_clamps_minimum_dimensions_to_2x2() {
        let mut emu = ShellVtEmulator::with_scrollback_limit(0, 1, 16);
        assert_eq!(emu.vt.screen().size(), (2, 2));
        emu.process(b"abcd\xf0\x9f\x93\xa6\r\n");
        assert!(!emu.render().is_empty());
    }
}
