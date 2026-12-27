use std::sync::Arc;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::ThemePalette;

use super::inline::parse_inline_spans_with_ranges;
use super::table_meta::{InlineCodeRange, InlineRanges, LinkRange, TableCellMeta, TableRowMeta};
use super::wrap::{
    next_grapheme_len, spans_display_width, str_display_width, wrap_spans_to_width_with_ranges,
    WrappableLine,
};
use super::{
    is_horizontal_rule, parse_opening_fence, strip_blockquote_prefix, strip_heading_prefix,
};

type WrappedCell = (Vec<Vec<Span<'static>>>, Vec<bool>, Vec<InlineRanges>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub(super) struct TableData {
    alignments: Vec<Alignment>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn find_closing_backtick_run(bytes: &[u8], start: usize, run_len: usize) -> Option<usize> {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - run_start == run_len {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn contains_unescaped_pipe(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut code_end: Option<usize> = None;
    while i < bytes.len() {
        if let Some(end) = code_end {
            if i >= end {
                code_end = None;
            } else {
                if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let run_len = i - run_start;
            if let Some(close_end) = find_closing_backtick_run(bytes, i, run_len) {
                code_end = Some(close_end);
            }
            continue;
        }
        if bytes[i] == b'|' {
            return true;
        }
        i += 1;
    }
    false
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut i = 0usize;
    let mut ended_with_unescaped_pipe = false;
    let mut code_end: Option<usize> = None;

    while i < bytes.len() {
        if let Some(end) = code_end {
            if i >= end {
                code_end = None;
            } else if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                cur.push('|');
                i += 2;
                ended_with_unescaped_pipe = false;
                continue;
            } else {
                let Some(ch) = trimmed[i..].chars().next() else {
                    break;
                };
                cur.push(ch);
                i += ch.len_utf8();
                ended_with_unescaped_pipe = false;
                continue;
            }
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
            cur.push('|');
            i += 2;
            ended_with_unescaped_pipe = false;
        } else if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                cur.push('`');
                i += 1;
            }
            let run_len = i - run_start;
            if let Some(close_end) = find_closing_backtick_run(bytes, i, run_len) {
                code_end = Some(close_end);
            }
            ended_with_unescaped_pipe = false;
        } else if bytes[i] == b'|' {
            if i > 0 {
                cells.push(cur.trim().replace('\t', " "));
            }
            cur.clear();
            ended_with_unescaped_pipe = true;
            i += 1;
        } else {
            let Some(ch) = trimmed[i..].chars().next() else {
                break;
            };
            cur.push(ch);
            ended_with_unescaped_pipe = false;
            i += ch.len_utf8();
        }
    }

    if !ended_with_unescaped_pipe || !cur.is_empty() {
        cells.push(cur.trim().replace('\t', " "));
    }

    cells
}

fn parse_delimiter_row(line: &str) -> Option<Vec<Alignment>> {
    if !contains_unescaped_pipe(line) {
        return None;
    }
    let cells = split_table_row(line);
    if cells.is_empty() {
        return None;
    }
    let mut alignments = Vec::with_capacity(cells.len());
    for cell in cells {
        let c = cell.trim();
        if c.is_empty() {
            return None;
        }
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let mid = c.strip_prefix(':').unwrap_or(c);
        let mid = mid.strip_suffix(':').unwrap_or(mid);
        if mid.is_empty() || !mid.chars().all(|ch| ch == '-') {
            return None;
        }
        let align = match (left, right) {
            (true, true) => Alignment::Center,
            (false, true) => Alignment::Right,
            _ => Alignment::Left,
        };
        alignments.push(align);
    }
    Some(alignments)
}

fn is_table_terminating_line(trimmed: &str) -> bool {
    trimmed.is_empty()
        || parse_opening_fence(trimmed).is_some()
        || strip_heading_prefix(trimmed).is_some()
        || strip_blockquote_prefix(trimmed).is_some()
        || is_horizontal_rule(trimmed)
        || !contains_unescaped_pipe(trimmed)
}

pub(super) fn try_parse_table(raw_lines: &[&str], start: usize) -> Option<(TableData, usize)> {
    let header_line = raw_lines.get(start)?;
    let delim_line = raw_lines.get(start + 1)?;

    let header_trimmed = header_line.trim();
    if parse_opening_fence(header_trimmed).is_some()
        || strip_blockquote_prefix(header_trimmed).is_some()
        || !contains_unescaped_pipe(header_trimmed)
    {
        return None;
    }

    let mut alignments = parse_delimiter_row(delim_line)?;
    let mut header = split_table_row(header_trimmed);
    if header.is_empty() {
        return None;
    }

    let mut rows = Vec::new();
    let mut idx = start + 2;
    while idx < raw_lines.len() {
        let row_trimmed = raw_lines[idx].trim();
        if is_table_terminating_line(row_trimmed) {
            break;
        }
        rows.push(split_table_row(row_trimmed));
        idx += 1;
    }

    let ncols = header
        .len()
        .max(alignments.len())
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);

    header.resize(ncols, String::new());
    alignments.resize(ncols, Alignment::Left);
    for row in &mut rows {
        row.resize(ncols, String::new());
    }

    Some((
        TableData {
            alignments,
            header,
            rows,
        },
        idx,
    ))
}

pub(super) fn render_table(
    table: &TableData,
    max_width: Option<usize>,
    theme: &ThemePalette,
    base_style: Style,
) -> Vec<WrappableLine> {
    let ncols = table.header.len();
    let mut header_style = Style::default()
        .fg(theme.table_header)
        .add_modifier(Modifier::BOLD);
    if theme.status_bar_bg != Color::Reset {
        header_style = header_style.bg(theme.status_bar_bg);
    }
    let border_style = Style::default().fg(theme.table_border);
    let arrow_color = Some(theme.accent_secondary);

    let parsed_header: Vec<(Vec<Span<'static>>, InlineRanges)> = table
        .header
        .iter()
        .map(|cell| {
            parse_inline_spans_with_ranges(
                cell,
                header_style,
                theme.inline_code,
                theme.inline_code_bg,
                theme.accent,
                arrow_color,
            )
        })
        .collect();

    let parsed_rows: Vec<Vec<(Vec<Span<'static>>, InlineRanges)>> = table
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    parse_inline_spans_with_ranges(
                        cell,
                        base_style,
                        theme.inline_code,
                        theme.inline_code_bg,
                        theme.accent,
                        arrow_color,
                    )
                })
                .collect()
        })
        .collect();

    let mut natural_widths = vec![1usize; ncols];
    for (c, (cell, _)) in parsed_header.iter().enumerate() {
        natural_widths[c] = natural_widths[c].max(spans_display_width(cell));
    }
    for row in &parsed_rows {
        for (c, (cell, _)) in row.iter().enumerate() {
            natural_widths[c] = natural_widths[c].max(spans_display_width(cell));
        }
    }

    let col_widths = allocate_column_widths(&natural_widths, max_width);

    let wrapped_header: Vec<WrappedCell> = parsed_header
        .into_iter()
        .enumerate()
        .map(|(c, (spans, ranges))| wrap_spans_to_width_with_ranges(spans, &ranges, col_widths[c]))
        .collect();

    let wrapped_rows: Vec<Vec<WrappedCell>> = parsed_rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .enumerate()
                .map(|(c, (spans, ranges))| {
                    wrap_spans_to_width_with_ranges(spans, &ranges, col_widths[c])
                })
                .collect()
        })
        .collect();

    let header_height = wrapped_header
        .iter()
        .map(|(lines, _, _)| lines.len())
        .max()
        .unwrap_or(1);
    let body_heights: Vec<usize> = wrapped_rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|(lines, _, _)| lines.len())
                .max()
                .unwrap_or(1)
        })
        .collect();
    let has_wrapped_rows = header_height > 1 || body_heights.iter().any(|&h| h > 1);

    let mut lines = Vec::new();
    lines.push(build_border_line(
        &col_widths,
        '┌',
        '─',
        '┬',
        '┐',
        border_style,
    ));

    for sub in 0..header_height {
        lines.push(build_table_content_line(
            &wrapped_header,
            sub,
            &col_widths,
            &table.alignments,
            border_style,
            header_style,
        ));
    }

    lines.push(build_border_line(
        &col_widths,
        '╞',
        '═',
        '╪',
        '╡',
        border_style,
    ));

    for (r_idx, row) in wrapped_rows.iter().enumerate() {
        let height = body_heights[r_idx];
        for sub in 0..height {
            lines.push(build_table_content_line(
                row,
                sub,
                &col_widths,
                &table.alignments,
                border_style,
                Style::default(),
            ));
        }
        if has_wrapped_rows && r_idx + 1 < wrapped_rows.len() {
            lines.push(build_border_line(
                &col_widths,
                '├',
                '─',
                '┼',
                '┤',
                border_style,
            ));
        }
    }

    lines.push(build_border_line(
        &col_widths,
        '└',
        '─',
        '┴',
        '┘',
        border_style,
    ));
    lines
}

fn allocate_column_widths(natural_widths: &[usize], max_width: Option<usize>) -> Vec<usize> {
    let ncols = natural_widths.len();
    if ncols == 0 {
        return Vec::new();
    }
    let Some(max_w) = max_width.filter(|&w| w > 0) else {
        return natural_widths.to_vec();
    };

    let chrome = 3 * ncols + 1;
    let natural_total: usize = natural_widths.iter().sum::<usize>() + chrome;
    if natural_total <= max_w {
        return natural_widths.to_vec();
    }

    let budget = max_w.saturating_sub(chrome);
    if budget < ncols {
        return vec![1usize; ncols];
    }

    let mut order: Vec<usize> = (0..ncols).collect();
    order.sort_by_key(|&c| natural_widths[c]);

    let mut widths = vec![1usize; ncols];
    let mut remaining_budget = budget;
    let mut remaining_cols = ncols;

    for (pos, &col_idx) in order.iter().enumerate() {
        let fair = remaining_budget / remaining_cols;
        if natural_widths[col_idx] <= fair {
            widths[col_idx] = natural_widths[col_idx];
            remaining_budget -= widths[col_idx];
            remaining_cols -= 1;
        } else {
            let rem_slice = &order[pos..];
            let base = remaining_budget / remaining_cols;
            let extra = remaining_budget % remaining_cols;
            for (k, &rem_idx) in rem_slice.iter().enumerate() {
                let bump = usize::from(k >= remaining_cols - extra);
                widths[rem_idx] = (base + bump).max(1);
            }
            break;
        }
    }

    widths
}

fn build_border_line(
    col_widths: &[usize],
    left: char,
    fill: char,
    mid: char,
    right: char,
    style: Style,
) -> WrappableLine {
    let mut s = String::new();
    s.push(left);
    for (idx, &w) in col_widths.iter().enumerate() {
        if idx > 0 {
            s.push(mid);
        }
        for _ in 0..(w + 2) {
            s.push(fill);
        }
    }
    s.push(right);
    let mut w = WrappableLine::plain(Line::from(Span::styled(s, style)));
    w.no_wrap = true;
    w
}

fn clamp_cell_spans_to_width(spans: &[Span<'static>], col_w: usize) -> Vec<Span<'static>> {
    if spans_display_width(spans) <= col_w {
        return spans.to_vec();
    }
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for sp in spans {
        let mut buf = String::new();
        let mut rest = sp.content.as_ref();
        while !rest.is_empty() {
            let g_len = next_grapheme_len(rest);
            let grapheme = &rest[..g_len];
            let gw = str_display_width(grapheme);
            if used + gw <= col_w {
                buf.push_str(grapheme);
                used += gw;
                rest = &rest[g_len..];
            } else {
                if used < col_w {
                    buf.push('…');
                }
                if !buf.is_empty() {
                    out.push(Span::styled(buf, sp.style));
                }
                return out;
            }
        }
        if !buf.is_empty() {
            out.push(Span::styled(buf, sp.style));
        }
    }
    out
}

fn build_table_content_line(
    wrapped_row: &[WrappedCell],
    subline: usize,
    col_widths: &[usize],
    alignments: &[Alignment],
    border_style: Style,
    cell_pad_style: Style,
) -> WrappableLine {
    let mut spans = Vec::new();
    spans.push(Span::styled("│", border_style));
    let mut cur_col = 1usize;
    let mut cells = Vec::with_capacity(col_widths.len());
    let mut row_inline_ranges = Vec::new();
    let mut row_link_ranges = Vec::new();

    for (c, &col_w) in col_widths.iter().enumerate() {
        let (cell_lines, cell_joined, cell_ranges_all) = &wrapped_row[c];
        let raw_cell_spans = cell_lines.get(subline).map(Vec::as_slice).unwrap_or(&[]);
        let cell_spans = clamp_cell_spans_to_width(raw_cell_spans, col_w);
        let joined_by_space = cell_joined.get(subline).copied().unwrap_or(false);
        let cell_w = spans_display_width(&cell_spans);
        let pad_total = col_w.saturating_sub(cell_w);
        let (pad_left, pad_right) = match alignments[c] {
            Alignment::Left => (0, pad_total),
            Alignment::Right => (pad_total, 0),
            Alignment::Center => (pad_total / 2, pad_total - pad_total / 2),
        };

        let left_pad_w = 1 + pad_left;
        let right_pad_w = pad_right + 1;
        let col_start = cur_col;
        let content_start = cur_col + left_pad_w;
        let content_cols = (cell_w > 0).then(|| (content_start, content_start + cell_w - 1));
        if let Some(cell_ranges) = cell_ranges_all.get(subline) {
            let cell_ns = ((c as u32) + 1) << 16;
            for r in &cell_ranges.code {
                if r.col_start < cell_w {
                    row_inline_ranges.push(InlineCodeRange {
                        id: cell_ns | (r.id & 0xffff),
                        col_start: r.col_start + content_start,
                        col_end: r.col_end.min(cell_w.saturating_sub(1)) + content_start,
                    });
                }
            }
            for r in &cell_ranges.links {
                if r.col_start < cell_w {
                    row_link_ranges.push(LinkRange {
                        id: cell_ns | (r.id & 0xffff),
                        col_start: r.col_start + content_start,
                        col_end: r.col_end.min(cell_w.saturating_sub(1)) + content_start,
                        url: Arc::clone(&r.url),
                    });
                }
            }
        }
        let total_cell_w = left_pad_w + cell_w + right_pad_w;
        let col_end = cur_col + total_cell_w - 1;
        cur_col += total_cell_w + 1;

        cells.push(TableCellMeta {
            col_start,
            col_end,
            content_cols,
            joined_by_space,
        });

        spans.push(Span::styled(" ".repeat(left_pad_w), cell_pad_style));
        spans.extend(cell_spans);
        spans.push(Span::styled(" ".repeat(right_pad_w), cell_pad_style));
        spans.push(Span::styled("│", border_style));
    }

    let mut w = WrappableLine::plain(Line::from(spans));
    w.no_wrap = true;
    w.table_row = Some(TableRowMeta {
        is_continuation: subline > 0,
        cells,
    });
    w.inline_code_ranges = row_inline_ranges;
    w.link_ranges = row_link_ranges;
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_cell_spans_steps_by_grapheme_without_splitting_zwj() {
        let zwj = "a\u{1f469}\u{200d}\u{1f52c}z";
        let spans = vec![Span::raw(zwj)];
        let clamped_w3 = clamp_cell_spans_to_width(&spans, 3);
        let text_w3: String = clamped_w3.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text_w3, "a\u{1f469}\u{200d}\u{1f52c}");

        let clamped_w2 = clamp_cell_spans_to_width(&spans, 2);
        let text_w2: String = clamped_w2.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text_w2, "a…");
    }
}
