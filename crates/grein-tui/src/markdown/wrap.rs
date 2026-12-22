use std::sync::Arc;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::table_meta::{
    push_or_extend_inline_code_range, push_or_extend_link_range, InlineCodeRange, InlineRanges,
    LinkRange, TableRowMeta,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeCopyTarget {
    pub start_col: usize,
    pub end_col: usize,
    pub text: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LineMeta {
    pub soft_wrapped: bool,
    pub joined_by_space: bool,
    pub hanging_indent_cols: usize,
    pub table_row: Option<Box<TableRowMeta>>,
    pub inline_code_ranges: Vec<InlineCodeRange>,
    pub link_ranges: Vec<LinkRange>,
    pub is_fence_chrome: bool,
    pub gutter_prefix_cols: usize,
    pub code_copy: Option<CodeCopyTarget>,
}

impl LineMeta {
    pub fn link_at(&self, col: usize) -> Option<&str> {
        self.link_ranges
            .iter()
            .find(|r| col >= r.col_start && col <= r.col_end)
            .map(|r| r.url.as_ref())
    }

    pub fn code_copy_at(&self, col: usize) -> Option<&str> {
        self.code_copy
            .as_ref()
            .filter(|target| col >= target.start_col && col < target.end_col)
            .map(|target| target.text.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappableLine {
    pub line: Line<'static>,
    pub is_list_item: bool,
    pub table_row: Option<TableRowMeta>,
    pub inline_code_ranges: Vec<InlineCodeRange>,
    pub link_ranges: Vec<LinkRange>,
    pub is_fence_chrome: bool,
    pub gutter_prefix_cols: usize,
    pub code_copy: Option<CodeCopyTarget>,
    pub(crate) soft_wrapped: bool,
    pub(crate) joined_by_space: bool,
    pub(crate) hanging_indent_cols: usize,
    pub(crate) no_wrap: bool,
}

impl WrappableLine {
    pub fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            is_list_item: false,
            table_row: None,
            inline_code_ranges: Vec::new(),
            link_ranges: Vec::new(),
            is_fence_chrome: false,
            gutter_prefix_cols: 0,
            code_copy: None,
            soft_wrapped: false,
            joined_by_space: false,
            hanging_indent_cols: 0,
            no_wrap: false,
        }
    }

    pub(crate) fn shift_cols(&mut self, delta: usize) {
        if delta == 0 {
            return;
        }
        for r in &mut self.inline_code_ranges {
            r.col_start += delta;
            r.col_end += delta;
        }
        for r in &mut self.link_ranges {
            r.col_start += delta;
            r.col_end += delta;
        }
        if self.gutter_prefix_cols > 0 {
            self.gutter_prefix_cols += delta;
        }
        if let Some(ref mut cc) = self.code_copy {
            cc.start_col += delta;
            cc.end_col += delta;
        }
        if let Some(ref mut tr) = self.table_row {
            for cell in &mut tr.cells {
                cell.col_start += delta;
                cell.col_end += delta;
                if let Some((s, e)) = cell.content_cols {
                    cell.content_cols = Some((s + delta, e + delta));
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SpanChunk {
    span: Span<'static>,
    code_id: Option<u32>,
    link: Option<(u32, Arc<str>)>,
}

#[derive(Debug, Clone)]
enum CellSegment {
    Word(Vec<SpanChunk>, usize),
    Space(Vec<SpanChunk>, usize),
}

struct MetaTracker<'a> {
    out_meta: &'a mut Vec<LineMeta>,
    next_meta: LineMeta,
    cur_code_ranges: Vec<InlineCodeRange>,
    cur_link_ranges: Vec<LinkRange>,
    hanging_indent_cols: usize,
}

fn detect_list_hanging_indent(line: &Line<'_>) -> Option<usize> {
    let mut chars = line.spans.iter().flat_map(|s| s.content.chars()).peekable();
    let mut cols = 0usize;

    if chars.peek() == Some(&'✦') {
        chars.next();
        if chars.next() != Some(' ') {
            return None;
        }
        cols += 2;
    }

    while chars.peek() == Some(&' ') {
        chars.next();
        cols += 1;
    }

    match chars.peek().copied() {
        Some('•') => {
            chars.next();
            (chars.next() == Some(' ')).then_some(cols + 2)
        }
        Some(ch) if ch.is_ascii_digit() => {
            let mut digits = 0usize;
            while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                chars.next();
                digits += 1;
                cols += 1;
                if digits > 9 {
                    return None;
                }
            }
            if matches!(chars.next(), Some('.' | ')')) && chars.next() == Some(' ') {
                Some(cols + 2)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn begin_continuation_row(
    cur_line: &mut Vec<Span<'static>>,
    cur_w: &mut usize,
    indent_cols: usize,
) {
    if indent_cols > 0 {
        cur_line.push(Span::raw(" ".repeat(indent_cols)));
        *cur_w = indent_cols;
    } else {
        *cur_w = 0;
    }
}

pub(crate) fn char_display_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

pub(crate) fn str_display_width(s: &str) -> usize {
    s.width()
}

fn is_regional_indicator(ch: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch)
}

fn is_grapheme_extend_char(ch: char) -> bool {
    !ch.is_control()
        && (ch.width() == Some(0)
            || ('\u{fe00}'..='\u{fe0f}').contains(&ch)
            || ('\u{e0100}'..='\u{e01ef}').contains(&ch)
            || ('\u{1f3fb}'..='\u{1f3ff}').contains(&ch)
            || ('\u{e0020}'..='\u{e007f}').contains(&ch))
}

pub(crate) fn next_grapheme_len(s: &str) -> usize {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return 0;
    };
    let mut len = first.len_utf8();
    if first == '\r' && s[len..].starts_with('\n') {
        return len + 1;
    }
    if is_regional_indicator(first) {
        if let Some(next) = chars.next() {
            if is_regional_indicator(next) {
                len += next.len_utf8();
            }
        }
        return len;
    }
    while let Some(ch) = s[len..].chars().next() {
        if ch == '\u{200d}' {
            len += ch.len_utf8();
            if let Some(joined) = s[len..].chars().next() {
                if !joined.is_control() {
                    len += joined.len_utf8();
                }
            }
        } else if is_grapheme_extend_char(ch) {
            len += ch.len_utf8();
        } else {
            break;
        }
    }
    len
}

pub(super) fn spans_display_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| str_display_width(s.content.as_ref())).sum()
}

pub(super) fn push_merged_span(target: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut() {
        if last.style == style {
            last.content.to_mut().push_str(text);
            return;
        }
    }
    target.push(Span::styled(text.to_string(), style));
}

fn push_chunk(
    target: &mut Vec<SpanChunk>,
    text: &str,
    style: Style,
    code_id: Option<u32>,
    link: Option<(u32, Arc<str>)>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut() {
        if last.span.style == style && last.code_id == code_id && last.link == link {
            last.span.content.to_mut().push_str(text);
            return;
        }
    }
    target.push(SpanChunk {
        span: Span::styled(text.to_string(), style),
        code_id,
        link,
    });
}

fn append_chunks_to_line(
    cur_line: &mut Vec<Span<'static>>,
    mut tracker: Option<&mut MetaTracker<'_>>,
    cur_w: &mut usize,
    chunks: Vec<SpanChunk>,
) {
    for chunk in chunks {
        let w = str_display_width(chunk.span.content.as_ref());
        if w > 0 {
            if let Some(t) = tracker.as_deref_mut() {
                if let Some(id) = chunk.code_id {
                    push_or_extend_inline_code_range(
                        &mut t.cur_code_ranges,
                        id,
                        *cur_w,
                        *cur_w + w - 1,
                    );
                }
                if let Some((id, url)) = &chunk.link {
                    push_or_extend_link_range(&mut t.cur_link_ranges, *id, url, *cur_w, *cur_w + w - 1);
                }
            }
            *cur_w += w;
        }
        push_merged_span(cur_line, chunk.span.content.as_ref(), chunk.span.style);
    }
}

fn tag_spans_with_ranges(
    spans: Vec<Span<'static>>,
    code_ranges: &[InlineCodeRange],
    link_ranges: &[LinkRange],
) -> Vec<SpanChunk> {
    if code_ranges.is_empty() && link_ranges.is_empty() {
        return spans
            .into_iter()
            .map(|span| SpanChunk {
                span,
                code_id: None,
                link: None,
            })
            .collect();
    }
    let mut out = Vec::new();
    let mut col = 0usize;
    for sp in spans {
        let style = sp.style;
        let mut buf = String::new();
        let mut active_code_id: Option<u32> = None;
        let mut active_link: Option<(u32, Arc<str>)> = None;
        let mut rest = sp.content.as_ref();
        while !rest.is_empty() {
            let g_len = next_grapheme_len(rest);
            let grapheme = &rest[..g_len];
            let gw = str_display_width(grapheme);
            let g_code_id = if gw > 0 {
                code_ranges
                    .iter()
                    .find(|r| col >= r.col_start && col <= r.col_end)
                    .map(|r| r.id)
            } else {
                active_code_id
            };
            let found_link = if gw > 0 {
                link_ranges
                    .iter()
                    .find(|r| col >= r.col_start && col <= r.col_end)
            } else {
                None
            };
            let link_changed = if gw > 0 {
                found_link.map(|r| (r.id, r.url.as_ref()))
                    != active_link.as_ref().map(|(id, u)| (*id, u.as_ref()))
            } else {
                false
            };

            if (g_code_id != active_code_id || link_changed) && !buf.is_empty() {
                push_chunk(&mut out, &buf, style, active_code_id, active_link.clone());
                buf.clear();
            }
            active_code_id = g_code_id;
            if link_changed {
                active_link = found_link.map(|r| (r.id, Arc::clone(&r.url)));
            }
            buf.push_str(grapheme);
            col += gw;
            rest = &rest[g_len..];
        }
        if !buf.is_empty() {
            push_chunk(&mut out, &buf, style, active_code_id, active_link);
        }
    }
    out
}

fn tokenize_spans(
    spans: Vec<Span<'static>>,
    code_ranges: &[InlineCodeRange],
    link_ranges: &[LinkRange],
    normalize_ws: bool,
) -> Vec<CellSegment> {
    let mut segments: Vec<CellSegment> = Vec::new();
    for chunk in tag_spans_with_ranges(spans, code_ranges, link_ranges) {
        let style = chunk.span.style;
        let code_id = chunk.code_id;
        let link = chunk.link;
        let text = chunk.span.content.as_ref();
        let mut cur_start = 0usize;
        let mut cur_is_ws: Option<bool> = None;

        for (byte_idx, ch) in text.char_indices() {
            let is_ws = ch.is_whitespace();
            match cur_is_ws {
                None => {
                    cur_is_ws = Some(is_ws);
                    cur_start = byte_idx;
                }
                Some(prev_ws) if prev_ws != is_ws => {
                    append_token_slice(
                        &mut segments,
                        &text[cur_start..byte_idx],
                        prev_ws,
                        style,
                        code_id,
                        link.clone(),
                        normalize_ws,
                    );
                    cur_is_ws = Some(is_ws);
                    cur_start = byte_idx;
                }
                Some(_) => {}
            }
        }
        if let Some(prev_ws) = cur_is_ws {
            append_token_slice(
                &mut segments,
                &text[cur_start..],
                prev_ws,
                style,
                code_id,
                link,
                normalize_ws,
            );
        }
    }
    segments
}

fn append_token_slice(
    segments: &mut Vec<CellSegment>,
    slice: &str,
    is_ws: bool,
    style: Style,
    code_id: Option<u32>,
    link: Option<(u32, Arc<str>)>,
    normalize_ws: bool,
) {
    if slice.is_empty() {
        return;
    }
    if is_ws {
        let text = if normalize_ws {
            slice.replace(['\t', '\n', '\r'], " ")
        } else {
            slice.to_string()
        };
        let w = str_display_width(&text);
        if let Some(CellSegment::Space(chunks, total_w)) = segments.last_mut() {
            push_chunk(chunks, &text, style, code_id, link);
            *total_w += w;
        } else {
            segments.push(CellSegment::Space(
                vec![SpanChunk {
                    span: Span::styled(text, style),
                    code_id,
                    link,
                }],
                w,
            ));
        }
    } else {
        let w = str_display_width(slice);
        if let Some(CellSegment::Word(chunks, total_w)) = segments.last_mut() {
            push_chunk(chunks, slice, style, code_id, link);
            *total_w += w;
        } else {
            segments.push(CellSegment::Word(
                vec![SpanChunk {
                    span: Span::styled(slice.to_string(), style),
                    code_id,
                    link,
                }],
                w,
            ));
        }
    }
}

fn push_wrapped_line(
    out: &mut Vec<Vec<Span<'static>>>,
    tracker: Option<&mut MetaTracker<'_>>,
    spans: Vec<Span<'static>>,
    next_joined_by_space: bool,
) {
    out.push(spans);
    if let Some(t) = tracker {
        let next_meta = LineMeta {
            soft_wrapped: true,
            joined_by_space: next_joined_by_space,
            hanging_indent_cols: t.hanging_indent_cols,
            ..LineMeta::default()
        };
        let mut finished = std::mem::replace(&mut t.next_meta, next_meta);
        finished.inline_code_ranges = std::mem::take(&mut t.cur_code_ranges);
        finished.link_ranges = std::mem::take(&mut t.cur_link_ranges);
        t.out_meta.push(finished);
    }
}

fn push_spans_char_wrapped(
    out: &mut Vec<Vec<Span<'static>>>,
    mut tracker: Option<&mut MetaTracker<'_>>,
    cur_line: &mut Vec<Span<'static>>,
    cur_w: &mut usize,
    chunks: Vec<SpanChunk>,
    max_width: usize,
    hanging_indent_cols: usize,
) {
    for chunk in chunks {
        let mut rest = chunk.span.content.as_ref();
        while !rest.is_empty() {
            let g_len = next_grapheme_len(rest);
            let grapheme = &rest[..g_len];
            let gw = str_display_width(grapheme);
            let row_base_w = if out.is_empty() { 0 } else { hanging_indent_cols };
            if *cur_w > row_base_w && *cur_w + gw > max_width {
                push_wrapped_line(
                    out,
                    tracker.as_deref_mut(),
                    std::mem::take(cur_line),
                    false,
                );
                begin_continuation_row(cur_line, cur_w, hanging_indent_cols);
            }
            if gw > 0 {
                if let Some(t) = tracker.as_deref_mut() {
                    if let Some(id) = chunk.code_id {
                        push_or_extend_inline_code_range(
                            &mut t.cur_code_ranges,
                            id,
                            *cur_w,
                            *cur_w + gw - 1,
                        );
                    }
                    if let Some((id, url)) = &chunk.link {
                        push_or_extend_link_range(
                            &mut t.cur_link_ranges,
                            *id,
                            url,
                            *cur_w,
                            *cur_w + gw - 1,
                        );
                    }
                }
            }
            push_merged_span(cur_line, grapheme, chunk.span.style);
            *cur_w += gw;
            rest = &rest[g_len..];
        }
    }
}

pub(super) fn wrap_spans_to_width_with_ranges(
    spans: Vec<Span<'static>>,
    ranges: &InlineRanges,
    col_width: usize,
) -> (Vec<Vec<Span<'static>>>, Vec<bool>, Vec<InlineRanges>) {
    let max_w = col_width.max(1);
    let segments = tokenize_spans(spans, &ranges.code, &ranges.links, true);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut out_meta: Vec<LineMeta> = Vec::new();
    let mut tracker = MetaTracker {
        out_meta: &mut out_meta,
        next_meta: LineMeta::default(),
        cur_code_ranges: Vec::new(),
        cur_link_ranges: Vec::new(),
        hanging_indent_cols: 0,
    };
    let mut cur_line: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    let mut pending_space: Option<(Vec<SpanChunk>, usize)> = None;

    for seg in segments {
        match seg {
            CellSegment::Space(sp_chunks, sp_w) => {
                if cur_w > 0 {
                    match &mut pending_space {
                        Some((existing, existing_w)) => {
                            for ch in sp_chunks {
                                push_chunk(
                                    existing,
                                    ch.span.content.as_ref(),
                                    ch.span.style,
                                    ch.code_id,
                                    ch.link,
                                );
                            }
                            *existing_w += sp_w;
                        }
                        None => pending_space = Some((sp_chunks, sp_w)),
                    }
                }
            }
            CellSegment::Word(word_chunks, word_w) => {
                let space_w = if cur_w > 0 {
                    pending_space.as_ref().map_or(0, |(_, w)| *w)
                } else {
                    0
                };

                if cur_w > 0 && cur_w + space_w + word_w <= max_w {
                    if let Some((sp_chunks, _)) = pending_space.take() {
                        append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, sp_chunks);
                    }
                    append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, word_chunks);
                } else {
                    let broke_on_ws = pending_space.take().is_some();
                    if cur_w > 0 {
                        push_wrapped_line(
                            &mut lines,
                            Some(&mut tracker),
                            std::mem::take(&mut cur_line),
                            broke_on_ws,
                        );
                        cur_w = 0;
                    }

                    if word_w <= max_w {
                        append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, word_chunks);
                    } else {
                        push_spans_char_wrapped(
                            &mut lines,
                            Some(&mut tracker),
                            &mut cur_line,
                            &mut cur_w,
                            word_chunks,
                            max_w,
                            0,
                        );
                    }
                }
            }
        }
    }

    if !cur_line.is_empty() || lines.is_empty() {
        push_wrapped_line(&mut lines, Some(&mut tracker), cur_line, false);
    }

    let mut joined_by_space = Vec::with_capacity(out_meta.len());
    let mut line_ranges = Vec::with_capacity(out_meta.len());
    for m in out_meta {
        joined_by_space.push(m.joined_by_space);
        line_ranges.push(InlineRanges {
            code: m.inline_code_ranges,
            links: m.link_ranges,
        });
    }
    (lines, joined_by_space, line_ranges)
}

pub fn wrap_tagged_lines_with_meta(
    lines: Vec<WrappableLine>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    let mut wrapped_lines = Vec::new();
    let mut wrapped_meta = Vec::new();
    let mut prev_list_item_rows: Option<usize> = None;

    for item in lines {
        if item.no_wrap || item.table_row.is_some() {
            prev_list_item_rows = None;
            wrapped_lines.push(item.line);
            wrapped_meta.push(LineMeta {
                soft_wrapped: item.soft_wrapped,
                joined_by_space: item.joined_by_space,
                hanging_indent_cols: item.hanging_indent_cols,
                table_row: item.table_row.map(Box::new),
                inline_code_ranges: item.inline_code_ranges,
                link_ranges: item.link_ranges,
                is_fence_chrome: item.is_fence_chrome,
                gutter_prefix_cols: item.gutter_prefix_cols,
                code_copy: item.code_copy,
            });
            continue;
        }
        let is_list_item = item.is_list_item && detect_list_hanging_indent(&item.line).is_some();
        let (fragments, mut meta) = wrap_styled_line_with_meta_opt(
            item.line,
            &item.inline_code_ranges,
            &item.link_ranges,
            max_width,
            is_list_item,
        );
        if let Some(m) = meta.first_mut() {
            m.is_fence_chrome = item.is_fence_chrome;
            m.gutter_prefix_cols = item.gutter_prefix_cols;
            m.code_copy = item.code_copy;
            if fragments.len() == 1 {
                if item.soft_wrapped {
                    m.soft_wrapped = true;
                    m.joined_by_space = item.joined_by_space;
                    m.hanging_indent_cols = item.hanging_indent_cols;
                }
                if let Some(table_row) = item.table_row {
                    m.table_row = Some(Box::new(table_row));
                }
            }
        }
        let cur_rows = fragments.len();

        if is_list_item {
            if let Some(prev_rows) = prev_list_item_rows {
                if prev_rows >= 3 || cur_rows >= 3 {
                    wrapped_lines.push(Line::raw(""));
                    wrapped_meta.push(LineMeta::default());
                }
            }
            prev_list_item_rows = Some(cur_rows);
        } else {
            prev_list_item_rows = None;
        }

        wrapped_lines.extend(fragments);
        wrapped_meta.extend(meta);
    }
    debug_assert_eq!(wrapped_lines.len(), wrapped_meta.len());
    (wrapped_lines, wrapped_meta)
}

pub fn wrap_styled_lines_plain_with_meta(
    lines: Vec<Line<'static>>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    wrap_tagged_lines_with_meta(
        lines.into_iter().map(WrappableLine::plain).collect(),
        max_width,
    )
}

pub fn wrap_styled_lines_with_meta(
    lines: Vec<Line<'static>>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    wrap_tagged_lines_with_meta(
        lines
            .into_iter()
            .map(|line| {
                let mut w = WrappableLine::plain(line);
                w.is_list_item = true;
                w
            })
            .collect(),
        max_width,
    )
}

pub fn wrap_styled_lines(lines: Vec<Line<'static>>, max_width: usize) -> Vec<Line<'static>> {
    wrap_styled_lines_with_meta(lines, max_width).0
}

pub fn wrap_styled_line(line: Line<'static>, max_width: usize) -> Vec<Line<'static>> {
    wrap_styled_line_with_meta(line, max_width).0
}

pub fn wrap_styled_line_with_meta(
    line: Line<'static>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    wrap_styled_line_with_meta_opt(line, &[], &[], max_width, true)
}

fn can_fast_path_line(line: &Line<'_>, max_width: usize) -> bool {
    if line
        .spans
        .iter()
        .any(|s| s.content.bytes().any(|b| b < 0x20 || b == 0x7f))
    {
        return false;
    }
    spans_display_width(&line.spans) <= max_width
}

fn wrap_styled_line_with_meta_opt(
    line: Line<'static>,
    inline_code_ranges: &[InlineCodeRange],
    link_ranges: &[LinkRange],
    max_width: usize,
    allow_list_format: bool,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    if max_width == 0 || can_fast_path_line(&line, max_width) {
        return (
            vec![line],
            vec![LineMeta {
                inline_code_ranges: inline_code_ranges.to_vec(),
                link_ranges: link_ranges.to_vec(),
                ..LineMeta::default()
            }],
        );
    }

    let raw_indent = if allow_list_format {
        detect_list_hanging_indent(&line).unwrap_or(0)
    } else {
        0
    };
    let hanging_indent_cols = if raw_indent > 0 && max_width > raw_indent + 8 {
        raw_indent
    } else {
        0
    };

    let line_style = line.style;
    let line_alignment = line.alignment;
    let segments = tokenize_spans(line.spans, inline_code_ranges, link_ranges, false);
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    let mut out_meta: Vec<LineMeta> = Vec::new();
    let mut tracker = MetaTracker {
        out_meta: &mut out_meta,
        next_meta: LineMeta::default(),
        cur_code_ranges: Vec::new(),
        cur_link_ranges: Vec::new(),
        hanging_indent_cols,
    };
    let mut cur_line: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    let mut has_word_on_line = false;
    let mut pending_ws: Option<(Vec<SpanChunk>, usize)> = None;

    for seg in segments {
        match seg {
            CellSegment::Space(sp_chunks, sp_w) => {
                if has_word_on_line {
                    match &mut pending_ws {
                        Some((existing, existing_w)) => {
                            for ch in sp_chunks {
                                push_chunk(
                                    existing,
                                    ch.span.content.as_ref(),
                                    ch.span.style,
                                    ch.code_id,
                                    ch.link,
                                );
                            }
                            *existing_w += sp_w;
                        }
                        None => pending_ws = Some((sp_chunks, sp_w)),
                    }
                } else {
                    push_spans_char_wrapped(
                        &mut out,
                        Some(&mut tracker),
                        &mut cur_line,
                        &mut cur_w,
                        sp_chunks,
                        max_width,
                        hanging_indent_cols,
                    );
                }
            }
            CellSegment::Word(word_chunks, word_w) => {
                let ws_w = if has_word_on_line {
                    pending_ws.as_ref().map_or(0, |(_, w)| *w)
                } else {
                    0
                };

                if cur_w + ws_w + word_w <= max_width {
                    if let Some((sp_chunks, _)) = pending_ws.take() {
                        append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, sp_chunks);
                    }
                    append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, word_chunks);
                } else {
                    let broke_on_ws = pending_ws.take().is_some();
                    let row_base_w = if out.is_empty() { 0 } else { hanging_indent_cols };
                    if cur_w > row_base_w && (has_word_on_line || word_w <= max_width) {
                        push_wrapped_line(
                            &mut out,
                            Some(&mut tracker),
                            std::mem::take(&mut cur_line),
                            broke_on_ws,
                        );
                        begin_continuation_row(&mut cur_line, &mut cur_w, hanging_indent_cols);
                    }

                    if cur_w + word_w <= max_width {
                        append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, word_chunks);
                    } else {
                        push_spans_char_wrapped(
                            &mut out,
                            Some(&mut tracker),
                            &mut cur_line,
                            &mut cur_w,
                            word_chunks,
                            max_width,
                            hanging_indent_cols,
                        );
                    }
                }
                has_word_on_line = true;
            }
        }
    }

    if let Some((sp_chunks, sp_w)) = pending_ws.take() {
        if cur_w + sp_w <= max_width {
            append_chunks_to_line(&mut cur_line, Some(&mut tracker), &mut cur_w, sp_chunks);
        }
    }

    if !cur_line.is_empty() || out.is_empty() {
        push_wrapped_line(&mut out, Some(&mut tracker), cur_line, false);
    }

    let lines = out
        .into_iter()
        .map(|spans| {
            let mut l = Line::from(spans).style(line_style);
            l.alignment = line_alignment;
            l
        })
        .collect::<Vec<_>>();
    debug_assert_eq!(lines.len(), out_meta.len());
    (lines, out_meta)
}
