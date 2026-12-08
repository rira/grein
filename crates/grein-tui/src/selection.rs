use crate::engine_port::PtyCell;
use crate::markdown::{char_display_width, LineMeta};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionPane {
    Transcript,
    Terminal,
    WorktreeDiff,
}

/// Inclusive cell-coordinate selection within a single TUI pane.
///
/// Both `anchor` and `focus` are `(row, col)` indices where `row` is the
/// unwrapped-scroll-relative content row and `col` is the 0-based display
/// column inside the pane's inner area. Selections cover `[start..=end]`
/// inclusively so `Drag`, `DoubleClick` (via [`word_bounds_at`]), and
/// `TripleClick` share identical endpoint semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneSelection {
    pub pane: SelectionPane,
    pub thread_id: Option<String>,
    pub anchor: (usize, usize),
    pub focus: (usize, usize),
    pub dragging: bool,
    pub drag_moved: bool,
    pub press_pos: Option<(u16, u16)>,
    pub cell_cols: Option<(usize, usize)>,
    pub selected_text: Option<String>,
}

impl PaneSelection {
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        normalize_bounds(self.anchor, self.focus)
    }

    pub fn matches_thread(&self, display_thread_id: &str) -> bool {
        self.thread_id.is_none() || self.thread_id.as_deref() == Some(display_thread_id)
    }
}

pub fn selection_thread_id(pane: SelectionPane, display_thread_id: &str) -> Option<String> {
    match pane {
        SelectionPane::WorktreeDiff => None,
        SelectionPane::Transcript | SelectionPane::Terminal => Some(display_thread_id.to_string()),
    }
}

pub fn resolve_same_table_cell(
    meta: &[LineMeta],
    start: (usize, usize),
    end: (usize, usize),
) -> Option<(usize, usize, usize)> {
    let (a, b) = normalize_bounds(start, end);
    let first_row = meta.get(a.0)?.table_row.as_deref()?;
    let (cell_idx, cell) = first_row.cells.iter().enumerate().find(|(_, c)| {
        a.1 >= c.col_start && a.1 <= c.col_end && b.1 >= c.col_start && b.1 <= c.col_end
    })?;

    for row in (a.0 + 1)..=b.0 {
        let tr = meta.get(row)?.table_row.as_deref()?;
        if !tr.is_continuation {
            return None;
        }
        let row_cell = tr.cells.get(cell_idx)?;
        if row_cell.col_start != cell.col_start || row_cell.col_end != cell.col_end {
            return None;
        }
    }

    Some((cell_idx, cell.col_start, cell.col_end))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaneRects {
    pub tree_inner: Option<Rect>,
    pub right_inner: Option<Rect>,
    pub composer_inner: Option<Rect>,
}

fn normalize_bounds(start: (usize, usize), end: (usize, usize)) -> ((usize, usize), (usize, usize)) {
    if start <= end {
        (start, end)
    } else {
        (end, start)
    }
}

fn line_non_trailing_space_limit(line: &Line<'_>) -> usize {
    let mut last_non_space: Option<usize> = None;
    let mut ordinal = 0usize;
    for span in &line.spans {
        for ch in span.content.chars() {
            if ch != ' ' {
                last_non_space = Some(ordinal + 1);
            }
            ordinal += 1;
        }
    }
    last_non_space.unwrap_or(0)
}

fn extract_single_line_cols(
    line: &Line<'_>,
    start_col: usize,
    end_col: usize,
    char_limit: Option<usize>,
) -> String {
    if start_col > end_col {
        return String::new();
    }
    let max_chars = char_limit.unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut cur_col = 0usize;
    let mut ordinal = 0usize;
    let mut last_included = false;

    for span in &line.spans {
        for ch in span.content.chars() {
            if ordinal >= max_chars {
                return out;
            }
            ordinal += 1;

            let cw = char_display_width(ch);
            if cw == 0 {
                if !ch.is_control() && last_included {
                    out.push(ch);
                }
                continue;
            }

            let ch_start = cur_col;
            let ch_end = cur_col + cw - 1;
            cur_col += cw;

            if ch_start > end_col {
                return out;
            }

            if ch_end >= start_col {
                out.push(ch);
                last_included = true;
            } else {
                last_included = false;
            }
        }
    }

    out
}

pub fn extract_lines_selection(
    lines: &[Line<'static>],
    meta: &[LineMeta],
    start: (usize, usize),
    end: (usize, usize),
) -> String {
    let (start, end) = normalize_bounds(start, end);
    if lines.is_empty() || start.0 >= lines.len() {
        return String::new();
    }

    let first_row = start.0;
    let last_row = end.0.min(lines.len() - 1);

    if let Some((cell_idx, _, _)) = resolve_same_table_cell(meta, start, (last_row, end.1)) {
        let mut out = String::new();
        for (row, line) in lines
            .iter()
            .enumerate()
            .take(last_row + 1)
            .skip(first_row)
        {
            let Some(cell) = meta
                .get(row)
                .and_then(|m| m.table_row.as_deref())
                .and_then(|tr| tr.cells.get(cell_idx))
            else {
                continue;
            };
            let slice = match cell.content_cols {
                Some((cs, ce)) => {
                    let row_start = if row == first_row { start.1.max(cs) } else { cs };
                    let row_end = if row == end.0 { end.1.min(ce) } else { ce };
                    extract_single_line_cols(line, row_start, row_end, None)
                }
                None => String::new(),
            };
            if row > first_row && cell.joined_by_space && !out.is_empty() && !slice.is_empty() {
                out.push(' ');
            }
            if !slice.is_empty() {
                out.push_str(&slice);
            }
        }
        return out;
    }

    let mut out = String::new();
    let mut logical_line_has_content = false;

    for (row, line) in lines
        .iter()
        .enumerate()
        .take(last_row + 1)
        .skip(first_row)
    {
        let row_meta = meta.get(row);
        let soft_wrapped = row_meta.is_some_and(|m| m.soft_wrapped);
        let joined_by_space = row_meta.is_some_and(|m| m.joined_by_space);
        let hanging_indent_cols = row_meta.map_or(0, |m| m.hanging_indent_cols);
        let base_start = if row == first_row { start.1 } else { 0 };
        let row_start_col = if soft_wrapped {
            base_start.max(hanging_indent_cols)
        } else {
            base_start
        };
        let row_end_col = if row == end.0 { end.1 } else { usize::MAX };
        let is_hard_ended = !meta.get(row + 1).is_some_and(|m| m.soft_wrapped);
        let char_limit = is_hard_ended.then(|| line_non_trailing_space_limit(line));

        let slice = extract_single_line_cols(line, row_start_col, row_end_col, char_limit);
        if row > first_row {
            if soft_wrapped {
                if joined_by_space && logical_line_has_content && !slice.is_empty() {
                    out.push(' ');
                }
            } else {
                out.push('\n');
                logical_line_has_content = false;
            }
        }
        if !slice.is_empty() {
            out.push_str(&slice);
            logical_line_has_content = true;
        }
    }

    out
}

fn is_blank_pty_cell(cell: &PtyCell) -> bool {
    !cell.is_wide_continuation && (cell.contents.is_empty() || cell.contents.chars().all(|c| c == ' '))
}

fn pty_row_effective_len(row: &[PtyCell], is_wrapped: bool) -> usize {
    if is_wrapped {
        return row.len();
    }
    let Some(last_content) = row
        .iter()
        .rposition(|cell| !cell.is_wide_continuation && !is_blank_pty_cell(cell))
    else {
        return 0;
    };
    let mut len = last_content + 1;
    while row.get(len).is_some_and(|cell| cell.is_wide_continuation) {
        len += 1;
    }
    len
}

fn extract_single_pty_row(
    row: &[PtyCell],
    is_wrapped: bool,
    raw_start: usize,
    raw_end: usize,
    out: &mut String,
) {
    if row.is_empty() || raw_start >= row.len() || raw_start > raw_end {
        return;
    }

    let mut col_start = raw_start;
    while col_start > 0 && row[col_start].is_wide_continuation {
        col_start -= 1;
    }

    let effective_len = pty_row_effective_len(row, is_wrapped);
    if col_start >= effective_len {
        return;
    }

    let mut col_end = raw_end.min(effective_len - 1);
    while col_end + 1 < row.len() && row[col_end + 1].is_wide_continuation {
        col_end += 1;
    }

    if col_start > col_end {
        return;
    }

    for cell in &row[col_start..=col_end] {
        if cell.is_wide_continuation {
            continue;
        }
        if cell.contents.is_empty() {
            out.push(' ');
        } else {
            out.push_str(&cell.contents);
        }
    }
}

pub fn extract_pty_selection(
    cells: &[Vec<PtyCell>],
    row_wrapped: &[bool],
    start: (usize, usize),
    end: (usize, usize),
) -> String {
    let (start, end) = normalize_bounds(start, end);
    if cells.is_empty() || start.0 >= cells.len() {
        return String::new();
    }

    let first_row = start.0;
    let last_row = end.0.min(cells.len() - 1);
    let mut out = String::new();

    for (r, row) in cells
        .iter()
        .enumerate()
        .take(last_row + 1)
        .skip(first_row)
    {
        let is_wrapped = row_wrapped.get(r).copied().unwrap_or(false);
        let raw_start = if r == first_row { start.1 } else { 0 };
        let raw_end = if r == end.0 {
            end.1
        } else {
            row.len().saturating_sub(1)
        };

        extract_single_pty_row(row, is_wrapped, raw_start, raw_end, &mut out);

        if r < last_row && !is_wrapped {
            out.push('\n');
        }
    }

    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordRunClass {
    Word,
    Whitespace,
    Symbol,
}

impl WordRunClass {
    fn of(ch: char) -> Self {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/' | '.' | '~') {
            Self::Word
        } else if ch.is_whitespace() {
            Self::Whitespace
        } else {
            Self::Symbol
        }
    }
}

fn trim_trailing_dots_for_word(
    line_text: &str,
    run_start: usize,
    run_end: usize,
    col: usize,
) -> (usize, usize) {
    let mut trimmed_end = run_end;
    let mut cur_col = 0usize;
    let mut cols_in_run: Vec<(char, usize, usize)> = Vec::new();
    for ch in line_text.chars() {
        let cw = char_display_width(ch);
        if cw == 0 {
            continue;
        }
        let s = cur_col;
        let e = cur_col + cw - 1;
        cur_col += cw;
        if s >= run_start && e <= run_end {
            cols_in_run.push((ch, s, e));
        }
    }
    let has_non_dot = cols_in_run.iter().any(|(ch, _, _)| *ch != '.');
    if !has_non_dot {
        return (run_start, run_end);
    }
    while let Some(&(ch, s, _)) = cols_in_run.last() {
        if ch == '.' && s > run_start {
            cols_in_run.pop();
            trimmed_end = cols_in_run.last().map_or(run_start, |&(_, _, e)| e);
        } else {
            break;
        }
    }
    if col <= trimmed_end {
        (run_start, trimmed_end)
    } else {
        (trimmed_end + 1, run_end)
    }
}

pub fn word_bounds_at(line_text: &str, col: usize) -> Option<(usize, usize)> {
    word_bounds_at_opt(line_text, col, true)
}

fn word_bounds_at_opt(
    line_text: &str,
    col: usize,
    trim_trailing_dot: bool,
) -> Option<(usize, usize)> {
    let mut cur_col = 0usize;
    let mut active_run: Option<(WordRunClass, usize, usize)> = None;

    for ch in line_text.chars() {
        let cw = char_display_width(ch);
        if cw == 0 {
            continue;
        }
        let ch_start = cur_col;
        let ch_end = cur_col + cw - 1;
        cur_col += cw;

        let class = WordRunClass::of(ch);
        match active_run {
            Some((run_class, run_start, _)) if run_class == class => {
                active_run = Some((run_class, run_start, ch_end));
            }
            Some((run_class, run_start, run_end)) => {
                if col >= run_start && col <= run_end {
                    return Some(if run_class == WordRunClass::Word && trim_trailing_dot {
                        trim_trailing_dots_for_word(line_text, run_start, run_end, col)
                    } else {
                        (run_start, run_end)
                    });
                }
                active_run = Some((class, ch_start, ch_end));
            }
            None => {
                active_run = Some((class, ch_start, ch_end));
            }
        }
    }

    active_run.and_then(|(run_class, run_start, run_end)| {
        (col >= run_start && col <= run_end).then(|| {
            if run_class == WordRunClass::Word && trim_trailing_dot {
                trim_trailing_dots_for_word(line_text, run_start, run_end, col)
            } else {
                (run_start, run_end)
            }
        })
    })
}

fn plain_text_effective(lines: &[Line<'static>], meta: &[LineMeta], row: usize) -> Option<String> {
    let line = lines.get(row)?;
    let is_hard_ended = !meta.get(row + 1).is_some_and(|m| m.soft_wrapped);
    let raw: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    Some(if is_hard_ended {
        raw.trim_end_matches(' ').to_string()
    } else {
        raw
    })
}

fn char_at_display_col(text: &str, col: usize) -> Option<char> {
    let mut cur_col = 0usize;
    for ch in text.chars() {
        let cw = char_display_width(ch);
        if cw == 0 {
            continue;
        }
        let ch_end = cur_col + cw - 1;
        if col >= cur_col && col <= ch_end {
            return Some(ch);
        }
        cur_col += cw;
    }
    None
}

fn table_cell_at(meta: &[LineMeta], row: usize, col: usize) -> Option<(usize, &crate::markdown::TableCellMeta)> {
    meta.get(row)?
        .table_row
        .as_deref()?
        .cells
        .iter()
        .enumerate()
        .find(|(_, c)| col >= c.col_start && col <= c.col_end)
}

fn content_span_for_row(
    lines: &[Line<'static>],
    meta: &[LineMeta],
    row: usize,
    cell_idx: Option<(usize, usize, usize)>,
) -> Option<(usize, usize, bool, bool)> {
    if let Some((ci, col_start, col_end)) = cell_idx {
        let tr = meta.get(row)?.table_row.as_deref()?;
        let cell = tr.cells.get(ci)?;
        if cell.col_start != col_start || cell.col_end != col_end {
            return None;
        }
        let (cs, ce) = cell.content_cols?;
        return Some((cs, ce, tr.is_continuation, cell.joined_by_space));
    }
    let m = meta.get(row)?;
    if m.table_row.is_some() {
        return None;
    }
    let eff = plain_text_effective(lines, meta, row)?;
    let total_w: usize = eff.chars().map(char_display_width).sum();
    if total_w == 0 {
        return None;
    }
    let cs = if m.soft_wrapped { m.hanging_indent_cols } else { 0 };
    (cs < total_w).then_some((cs, total_w - 1, m.soft_wrapped, m.joined_by_space))
}

#[allow(clippy::type_complexity)]
pub fn resolve_double_click_selection(
    lines: &[Line<'static>],
    meta: &[LineMeta],
    row: usize,
    col: usize,
) -> Option<((usize, usize), (usize, usize), Option<(usize, usize)>)> {
    let table_info = table_cell_at(meta, row, col).map(|(idx, c)| (idx, c.col_start, c.col_end));
    let cell_cols = table_info.map(|(_, cs, ce)| (cs, ce));

    if let Some(code_range) = meta
        .get(row)
        .and_then(|m| {
            m.inline_code_ranges
                .iter()
                .find(|r| col >= r.col_start && col <= r.col_end)
                .copied()
        })
    {
        let range_on_row = |r_idx: usize| -> Option<(usize, usize)> {
            let m = meta.get(r_idx)?;
            if let Some((ci, cs, ce)) = table_info {
                let tr = m.table_row.as_deref()?;
                let cell = tr.cells.get(ci)?;
                if cell.col_start != cs || cell.col_end != ce {
                    return None;
                }
            }
            m.inline_code_ranges
                .iter()
                .find(|r| r.id == code_range.id)
                .map(|r| (r.col_start, r.col_end))
        };

        let is_cont_row = |r_idx: usize| -> bool {
            let Some(m) = meta.get(r_idx) else {
                return false;
            };
            if table_info.is_some() {
                m.table_row.as_deref().is_some_and(|tr| tr.is_continuation)
            } else {
                m.soft_wrapped
            }
        };

        let mut start = (row, code_range.col_start);
        while start.0 > 0 && is_cont_row(start.0) {
            let prev = start.0 - 1;
            if let Some((ps, _)) = range_on_row(prev) {
                start = (prev, ps);
            } else {
                break;
            }
        }

        let mut end = (row, code_range.col_end);
        while end.0 + 1 < lines.len() && is_cont_row(end.0 + 1) {
            let next = end.0 + 1;
            if let Some((_, ne)) = range_on_row(next) {
                end = (next, ne);
            } else {
                break;
            }
        }

        return Some((start, end, cell_cols));
    }

    let eff = plain_text_effective(lines, meta, row)?;
    let (cs, ce, _, _) = content_span_for_row(lines, meta, row, table_info)?;
    if col < cs || col > ce {
        return None;
    }
    let has_char_cont_next = row + 1 < lines.len()
        && content_span_for_row(lines, meta, row + 1, table_info)
            .is_some_and(|(_, _, is_cont, joined_by_space)| is_cont && !joined_by_space);
    let (ws, we) = word_bounds_at_opt(&eff, col, !has_char_cont_next)?;
    let ws = ws.max(cs);
    let we = we.min(ce);
    if ws > we {
        return None;
    }

    let is_word_token = char_at_display_col(&eff, col)
        .is_some_and(|ch| WordRunClass::of(ch) == WordRunClass::Word);
    if !is_word_token {
        return Some(((row, ws), (row, we), cell_cols));
    }

    let mut start = (row, ws);
    while start.0 > 0 && start.1 == content_span_for_row(lines, meta, start.0, table_info)?.0 {
        let (_, _, is_cont, joined_by_space) =
            content_span_for_row(lines, meta, start.0, table_info)?;
        if !is_cont || joined_by_space {
            break;
        }
        let prev = start.0 - 1;
        let Some((pcs, pce, _, _)) = content_span_for_row(lines, meta, prev, table_info) else {
            break;
        };
        if meta
            .get(prev)
            .is_some_and(|m| m.inline_code_ranges.iter().any(|r| pce >= r.col_start && pce <= r.col_end))
        {
            break;
        }
        let prev_eff = plain_text_effective(lines, meta, prev)?;
        if !char_at_display_col(&prev_eff, pce)
            .is_some_and(|ch| WordRunClass::of(ch) == WordRunClass::Word)
        {
            break;
        }
        let Some((pws, pwe)) = word_bounds_at_opt(&prev_eff, pce, false) else {
            break;
        };
        if pwe < pce {
            break;
        }
        start = (prev, pws.max(pcs));
    }

    let mut end = (row, we);
    while end.0 + 1 < lines.len() && end.1 == content_span_for_row(lines, meta, end.0, table_info)?.1 {
        let next = end.0 + 1;
        let Some((ncs, nce, is_cont, joined_by_space)) =
            content_span_for_row(lines, meta, next, table_info)
        else {
            break;
        };
        if !is_cont || joined_by_space {
            break;
        }
        if meta
            .get(next)
            .is_some_and(|m| m.inline_code_ranges.iter().any(|r| ncs >= r.col_start && ncs <= r.col_end))
        {
            break;
        }
        let next_eff = plain_text_effective(lines, meta, next)?;
        if !char_at_display_col(&next_eff, ncs)
            .is_some_and(|ch| WordRunClass::of(ch) == WordRunClass::Word)
        {
            break;
        }
        let next_has_cont = next + 1 < lines.len()
            && content_span_for_row(lines, meta, next + 1, table_info)
                .is_some_and(|(_, _, ic, jbs)| ic && !jbs);
        let Some((nws, nwe)) = word_bounds_at_opt(&next_eff, ncs, !next_has_cont) else {
            break;
        };
        if nws > ncs {
            break;
        }
        end = (next, nwe.min(nce));
    }

    Some((start, end, cell_cols))
}

pub fn apply_selection_highlight(
    buf: &mut Buffer,
    area: Rect,
    scroll_y: usize,
    sel: &PaneSelection,
    bg: Color,
    fg: Color,
) {
    let visible = area.intersection(*buf.area());
    if visible.width == 0 || visible.height == 0 {
        return;
    }

    let (start, end) = sel.ordered();
    let highlight_style = Style::default()
        .bg(bg)
        .fg(fg)
        .remove_modifier(Modifier::REVERSED);

    for y in visible.top()..visible.bottom() {
        let row = scroll_y + usize::from(y - area.y);
        if row < start.0 || row > end.0 {
            continue;
        }
        for x in visible.left()..visible.right() {
            let col = usize::from(x - area.x);
            let selected = match sel.cell_cols {
                Some((c_start, c_end)) => {
                    let row_start = if row == start.0 {
                        start.1.max(c_start)
                    } else {
                        c_start
                    };
                    let row_end = if row == end.0 {
                        end.1.min(c_end)
                    } else {
                        c_end
                    };
                    col >= row_start && col <= row_end
                }
                None => (row, col) >= start && (row, col) <= end,
            };
            if selected {
                buf[(x, y)].set_style(highlight_style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::wrap_styled_lines_with_meta;

    #[test]
    fn test_extract_lines_selection_strips_bullet_hanging_indent_multi_row() {
        let raw = vec![
            Line::raw("• alpha beta gamma delta"),
            Line::raw("1. first second third"),
        ];
        let (wrapped, meta) = wrap_styled_lines_with_meta(raw, 14);

        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (0, 0), (1, 20)),
            "• alpha beta gamma delta"
        );
        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (0, 0), (5, 20)),
            "• alpha beta gamma delta\n\n1. first second third"
        );

        let url_raw = vec![Line::raw("• https://example.com/very/long/path")];
        let (url_wrapped, url_meta) = wrap_styled_lines_with_meta(url_raw, 14);
        assert_eq!(
            extract_lines_selection(&url_wrapped, &url_meta, (0, 0), (3, 20)),
            "• https://example.com/very/long/path"
        );
    }

    #[test]
    fn test_extract_lines_selection_single_continuation_row_with_hanging_indent() {
        let raw = vec![Line::raw("• alpha beta gamma delta")];
        let (wrapped, meta) = wrap_styled_lines_with_meta(raw, 14);

        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (1, 0), (1, 13)),
            "gamma delta"
        );
        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (1, 4), (1, 6)),
            "mma"
        );
        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (1, 0), (1, 1)),
            ""
        );
        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (0, 0), (1, 1)),
            "• alpha beta"
        );
    }
}
